// The pattern box: where a pattern file of the user's runs. The app shows this script's page in a
// closed frame (its own origin, no storage, no network, nothing of the app's), and the file
// itself runs one step further in, in a worker made here, so a file that hangs can be
// stopped. The app sends a file's text and asks for pictures; this page hands the worker's
// answers back. A file reaches only what it is given: a canvas, the colors, and the toolkit.
'use strict';

/** How long a file may take to load, and one picture to draw, before it is stopped. */
const LOAD_MS = 4000;
const DRAW_MS = 5000;

/** The toolkit's text, made into one value named `kit` at the head of every worker. */
let kit = null;
/** The files that are loaded, by the name the app gave each. */
const files = new Map();

const say = (message, transfer) => parent.postMessage(message, '*', transfer || []);

// A pattern written as shaders: one fragment shader a layer, drawn on the graphics card.
// The first layer has nothing behind it; each later one can read the layer before it with
// behind(p), so a moving layer can be seen through one that bends or tints it. This is
// made into the worker's text as it stands, so it uses nothing from outside itself.
function shading() {
  const HEAD = [
    '#version 300 es',
    'precision highp float;',
    'uniform vec2 size;',
    'uniform float time;',
    'uniform float scale;',
    'uniform vec3 stops[8];',
    'uniform int count;',
    'uniform float pixels;',
    'uniform sampler2D layerBehind;',
    'out vec4 shaded;',
    'vec3 gradient(float t) { float f = clamp(t, 0.0, 1.0) * float(count - 1); int i = int(min(floor(f), float(count - 2))); return mix(stops[i], stops[i + 1], f - float(i)); }',
    'vec4 behind(vec2 p) { return texture(layerBehind, vec2(p.x / size.x, 1.0 - p.y / size.y)); }',
    '#line 1',
    '',
  ].join('\n');
  const TAIL = '\nvoid main() { shaded = vec4(paint(vec2(gl_FragCoord.x, size.y * pixels - gl_FragCoord.y) / pixels).rgb, 1.0); }\n';
  const CORNERS = '#version 300 es\nvoid main() { gl_Position = vec4(float((gl_VertexID << 1) & 2) * 2.0 - 1.0, float(gl_VertexID & 2) * 2.0 - 1.0, 0.0, 1.0); }\n';
  /** At most this many layers in one pattern. */
  const MOST = 4;
  let canvas = null;
  let gl = null;
  /** Each pattern's layers as programs, made the first time it is drawn. */
  const made = new Map();
  /** The pictures the layers but the last are drawn into, and their size. */
  let targets = [];
  let sized = '';

  function piece(kind, text, what) {
    const shader = gl.createShader(kind);
    gl.shaderSource(shader, text);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      const said = (gl.getShaderInfoLog(shader) || 'It could not be compiled.').trim();
      gl.deleteShader(shader);
      throw new Error(what + ': ' + said);
    }
    return shader;
  }

  function programs(p) {
    if (made.has(p)) return made.get(p);
    const texts = Array.isArray(p.layers) ? p.layers : [p.shader];
    if (texts.length < 1 || texts.length > MOST || !texts.every((t) => typeof t === 'string')) throw new Error('A shader pattern has one to ' + MOST + ' layers, each a text.');
    const corners = piece(gl.VERTEX_SHADER, CORNERS, 'The app');
    const all = texts.map((text, i) => {
      const what = texts.length > 1 ? 'Layer ' + (i + 1) : 'The shader';
      const program = gl.createProgram();
      gl.attachShader(program, corners);
      gl.attachShader(program, piece(gl.FRAGMENT_SHADER, HEAD + text + TAIL, what));
      gl.linkProgram(program);
      if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(what + ': ' + (gl.getProgramInfoLog(program) || 'It could not be put together.').trim());
      const at = {};
      for (const name of ['size', 'time', 'scale', 'stops', 'count', 'pixels', 'layerBehind']) at[name] = gl.getUniformLocation(program, name);
      return { program, at };
    });
    made.set(p, all);
    return all;
  }

  return (p, m, pw, ph) => {
    if (!gl) {
      canvas = new OffscreenCanvas(pw, ph);
      gl = canvas.getContext('webgl2', { alpha: false, antialias: false, depth: false, stencil: false });
      if (!gl) throw new Error('This PC cannot draw shaders here (no WebGL 2).');
      gl.bindVertexArray(gl.createVertexArray());
    }
    if (gl.isContextLost()) throw new Error('The graphics card stopped drawing this pattern.');
    const layers = programs(p);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    const want = pw + 'x' + ph + 'x' + (layers.length - 1);
    if (sized !== want) {
      for (const t of targets) {
        gl.deleteFramebuffer(t.frame);
        gl.deleteTexture(t.picture);
      }
      targets = [];
      for (let i = 0; i < layers.length - 1; i++) {
        const picture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, picture);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, pw, ph, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.MIRRORED_REPEAT);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.MIRRORED_REPEAT);
        const frame = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, frame);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, picture, 0);
        targets.push({ frame, picture });
      }
      sized = want;
    }
    const stops = new Float32Array(24);
    const count = Math.max(2, Math.min(8, m.stops.length));
    for (let i = 0; i < count; i++) for (let c = 0; c < 3; c++) stops[i * 3 + c] = ((m.stops[Math.min(i, m.stops.length - 1)] || [0, 0, 0])[c] || 0) / 255;
    gl.viewport(0, 0, pw, ph);
    gl.activeTexture(gl.TEXTURE0);
    layers.forEach(({ program, at }, i) => {
      gl.bindFramebuffer(gl.FRAMEBUFFER, i < layers.length - 1 ? targets[i].frame : null);
      gl.bindTexture(gl.TEXTURE_2D, i > 0 ? targets[i - 1].picture : null);
      gl.useProgram(program);
      gl.uniform2f(at.size, m.w, m.h);
      gl.uniform1f(at.time, m.time);
      gl.uniform1f(at.scale, m.scale);
      gl.uniform3fv(at.stops, stops);
      gl.uniform1i(at.count, count);
      gl.uniform1f(at.pixels, pw / m.w);
      gl.uniform1i(at.layerBehind, 0);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    });
    return canvas.transferToImageBitmap();
  };
}

// What a worker runs before the file's own text. The file's `pattern(...)` and
// `gradient(...)` calls are noted, and the app is told what was found.
const before = () => `'use strict';
${kit}
const patterns = [], gradients = [];
const pattern = (p) => { patterns.push(p); };
const gradient = (g) => { gradients.push(g); };
let canvas = null, ctx = null;
const shade = (${shading})();
self.onmessage = (e) => {
  const m = e.data;
  try {
    const p = patterns[m.index];
    if (!p) throw new Error('The file has no such pattern.');
    const pw = Math.max(1, Math.min(8192, Math.round(m.w * m.dpr)));
    const ph = Math.max(1, Math.min(8192, Math.round(m.h * m.dpr)));
    if (typeof p.shader === 'string' || Array.isArray(p.layers)) {
      const bitmap = shade(p, m, pw, ph);
      return postMessage({ seq: m.seq, bitmap }, [bitmap]);
    }
    if (typeof p.draw !== 'function') throw new Error('The pattern has no draw function and no shader.');
    if (!canvas || canvas.width !== pw || canvas.height !== ph) {
      canvas = new OffscreenCanvas(pw, ph);
      ctx = canvas.getContext('2d');
    }
    ctx.reset();
    ctx.setTransform(m.dpr, 0, 0, m.dpr, 0, 0);
    p.draw(ctx, { w: m.w, h: m.h, stops: m.stops, scale: m.scale, time: m.time }, kit);
    const bitmap = canvas.transferToImageBitmap();
    postMessage({ seq: m.seq, bitmap }, [bitmap]);
  } catch (err) {
    postMessage({ seq: m.seq, error: String((err && err.message) || err) });
  }
};
{
`;
const after = `
}
postMessage({
  loaded: true,
  patterns: patterns.map((p) => ({ name: String((p && p.name) || ''), moves: !!(p && p.moves) })),
  gradients: gradients.map((g) => ({ name: String((g && g.name) || ''), colors: Array.isArray(g && g.colors) ? g.colors.map(String) : [] })),
});
`;

/** Stops a file's worker; whatever was asked of it is answered with `why`. */
function stop(id, why) {
  const file = files.get(id);
  if (!file) return;
  file.worker.terminate();
  URL.revokeObjectURL(file.address);
  clearTimeout(file.loading);
  for (const [seq, timer] of file.asked) {
    clearTimeout(timer);
    say({ type: 'drawn', id, seq, error: why });
  }
  file.asked.clear();
  file.stopped = why;
}

function load(id, source) {
  stop(id, 'The file was loaded again.');
  const head = before();
  const address = URL.createObjectURL(new Blob([head, source, after], { type: 'text/javascript' }));
  // A plain worker, not a module: a closed frame's origin is one of its own, and there a module worker does not load.
  const worker = new Worker(address);
  const file = { worker, address, asked: new Map(), loading: 0, stopped: '' };
  files.set(id, file);
  const failed = (error, line) => {
    if (files.get(id) !== file || file.stopped) return;
    const wasLoading = file.loading !== 0;
    stop(id, error);
    if (wasLoading) say({ type: 'loaded', id, error, line });
  };
  file.loading = setTimeout(() => failed('The file took too long to load and was stopped.'), LOAD_MS);
  worker.onmessage = (e) => {
    const m = e.data;
    if (files.get(id) !== file || file.stopped || !m) return;
    if (m.loaded) {
      clearTimeout(file.loading);
      file.loading = 0;
      say({ type: 'loaded', id, patterns: m.patterns, gradients: m.gradients });
    } else if (file.asked.has(m.seq)) {
      clearTimeout(file.asked.get(m.seq));
      file.asked.delete(m.seq);
      if (m.bitmap) say({ type: 'drawn', id, seq: m.seq, bitmap: m.bitmap }, [m.bitmap]);
      else say({ type: 'drawn', id, seq: m.seq, error: String(m.error) });
    }
  };
  // A mistake in the file's text, or one it makes outside a draw: the line is counted in the file itself.
  const lines = head.split('\n').length - 1;
  worker.onerror = (e) => {
    e.preventDefault();
    const line = e.lineno > lines ? e.lineno - lines : undefined;
    failed(String(e.message || 'The file could not be read as a script.').replace(/^Uncaught /, ''), line);
  };
}

function draw(m) {
  const file = files.get(m.id);
  if (!file || file.stopped) return say({ type: 'drawn', id: m.id, seq: m.seq, error: (file && file.stopped) || 'The file is not loaded.' });
  file.asked.set(
    m.seq,
    setTimeout(() => stop(m.id, 'The pattern took too long to draw and was stopped.'), DRAW_MS),
  );
  file.worker.postMessage({ seq: m.seq, index: m.index, w: m.w, h: m.h, dpr: m.dpr, stops: m.stops, scale: m.scale, time: m.time });
}

addEventListener('message', (e) => {
  // Only the page this frame is in speaks to it.
  if (e.source !== parent || !e.data) return;
  const m = e.data;
  if (m.type === 'kit') {
    // The toolkit is a module's text: without its `export` words and inside a function, it is
    // one value, and none of its own names is in the file's way.
    const names = Array.isArray(m.names) ? m.names.filter((n) => /^[A-Za-z_$][\w$]*$/.test(n)) : [];
    kit = `const kit = (() => {
${String(m.source).replace(/^export /gm, '')}
return Object.freeze({ ${names.join(', ')} });
})();`;
  }
  else if (!kit) return;
  else if (m.type === 'load') load(String(m.id), String(m.source));
  else if (m.type === 'draw') draw(m);
  else if (m.type === 'drop') {
    stop(String(m.id), 'The file was removed.');
    files.delete(String(m.id));
  }
});

say({ type: 'ready' });
