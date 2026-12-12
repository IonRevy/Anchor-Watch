/**
 * The pattern files the user added (Settings, System, Theme): scripts that hold patterns,
 * gradients or both, made with the pattern tool or by hand (the format: AW Pattern Tool/README.md).
 * A file is kept on this PC as its text and what it was found to hold. Its text runs only
 * in the pattern box (lib/patternBox.ts), never in the app's page; a gradient is plain
 * colors once it has been read, and is not run again.
 */
import { drop, FileError, load, type Listed } from './patternBox';

export interface OwnFile extends Listed {
  /** The file's name without `.js`: what it is known by and removed by. */
  name: string;
  source: string;
}

export const FILES_KEY = 'aw.pattern.files';
/** A file's text, at most. */
const MOST_TEXT = 256 * 1024;
const MOST_FILES = 100;

/** What a pattern or gradient of a file is chosen by. */
export const ownPattern = (file: string, index: number) => `own:${file}:${index}`;
export const ownGradient = (file: string, index: number) => `own:${file}:g${index}`;

function kept(): OwnFile[] {
  try {
    const all: unknown = JSON.parse(localStorage.getItem(FILES_KEY) ?? '[]');
    if (!Array.isArray(all)) return [];
    return all.filter(
      (f): f is OwnFile => !!f && typeof f.name === 'string' && typeof f.source === 'string' && Array.isArray(f.patterns) && Array.isArray(f.gradients),
    );
  } catch {
    return [];
  }
}

/** A file's name as the list shows it: what it was called, without its ending. */
export function fileName(given: string): string {
  const name = given
    .replace(/\.js$/i, '')
    .replace(/[:\\/]/g, ' ')
    .trim()
    .slice(0, 40);
  return name || 'Pattern file';
}

class PatternFiles {
  list = $state.raw<OwnFile[]>(kept());
  /** False where the files are only tried out and not kept (the pattern tool's page). */
  keeping = true;

  /** Reads the list again, after another window changed it. */
  reload() {
    this.list = kept();
  }

  private put(list: OwnFile[]) {
    this.list = list;
    if (!this.keeping) return;
    localStorage.setItem(FILES_KEY, JSON.stringify(list));
  }

  /**
   * Adds a file, or puts it in place of the one of that name. Its text is run in the box
   * to find what it holds; a mistake in it comes back as a FileError and nothing is added.
   */
  async add(given: string, source: string): Promise<OwnFile> {
    const name = fileName(given);
    if (source.length > MOST_TEXT) throw new FileError('The file is too large to be a pattern file (256 KB at most).');
    if (!this.list.some((f) => f.name === name) && this.list.length >= MOST_FILES) throw new FileError(`At most ${MOST_FILES} pattern files are kept. Remove one first.`);
    const listed = await load(name, source);
    const file: OwnFile = { name, source, ...listed };
    const at = this.list.findIndex((f) => f.name === name);
    try {
      this.put(at < 0 ? [...this.list, file] : this.list.map((f, i) => (i === at ? file : f)));
    } catch {
      throw new FileError('There is no room left on this PC to keep the file.');
    }
    return file;
  }

  remove(name: string) {
    drop(name);
    this.put(this.list.filter((f) => f.name !== name));
  }
}

export const files = new PatternFiles();
