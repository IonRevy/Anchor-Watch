# The pattern behind the app

The record of the pattern the app can draw behind its page (Settings, System, Theme): what was decided, how the interface's colors are worked out from it, what was tried and taken out, and what it costs. The patterns were first redrawn in code from a set of twenty pictures and tried on a preview site; both are gone, and this is what was learned from them. Writing a pattern or gradient file of your own is covered by the pattern tool, a repository of its own (`AW Pattern Tool/`).

## Where the code is

In the app (`apps/desktop/src`):

- `lib/patterns.ts`: the nineteen drawing routines and the twenty gradients. To change a pattern, change its `draw`.
- `lib/patternKit.js`: what they are drawn with (colors, chance, lines, grids of marks, characters, cells). Plain JavaScript, because its text is also handed to a user's pattern file as its toolkit.
- `lib/patternFiles.svelte.ts`, `lib/patternBox.ts`, `lib/patternBoxFrame.js`: pattern files the user adds, and the closed box they run in. The format and a site for writing them: `AW Pattern Tool/README.md`.
- `lib/patternColors.ts`: the interface's colors from the gradient behind the panels (below).
- `lib/pattern.svelte.ts`: the settings (on or off, which pattern, gradient or theme colors, which gradient, blur, panel dimming, scale, movement and its speed, accents), kept on this PC under `aw.pattern` and followed by every open window.
- `components/PatternBackdrop.svelte`: there while the pattern is on. Draws it behind the page and makes the panels and floating windows see-through, blurred and dimmed, from outside those components. Two lists at its top are all that is said about the page: `PANELS` (which boxes are panels, the Studio's among them) and `LAYERS` (the layers over the page, where menus and windows are). A new panel in the app is added to `PANELS`, and a panel the app moves into another wrapper has to be followed there: the selectors name each panel's place (the chat went solid when the app put it inside `.cover`, until the list said so).
- `components/settings/ThemePage.svelte`: the settings, under the theme list: a Pattern switch that opens them, gradient or theme colors beside it, the patterns on the left and the gradients on the right, then the accent choice (there only while the pattern is drawn in a gradient), blur, panel dimming and scale, and movement with its speed (only for a pattern that can move). A glyph beside the switch puts the settings back to the defaults. The last row of each list adds a pattern file of the user's; what a file holds is listed after the app's own, each row with a bin that removes the file after asking.

## The combination (decided 2026-12-07)

After trying the pattern inside panels, panels colored by hand from a gradient, colors picked from the gradient's ends, and every element adapting by itself, this is what stays, and what the app now has:

- The pattern is the **app's background**. Panels show it through a blur, dimmed by a chosen share of the base color laid over it (the Panel dimming slider; 30% to start).
- **Patterns and gradients are separate lists.** Any pattern is drawn in any gradient, or in the theme's colors.
- The interface's colors **adapt** to what is behind the panels, always: one set for the whole window (below).
- **Menus and windows over the page are see-through too** (the profile menu, Settings, notices): the same blur and dimming as a panel. Found by their color, not listed: whatever in the layers over the page is filled with the base. Boxes filled with the base inside such a window (a group's picture in its options) are see-through as well, so none is a solid block in it.
- **Accents** come from the gradient as a square or tetradic harmony when the pattern is drawn in a gradient; a pattern drawn in the theme's colors keeps the theme's accents.
- **Blur**, **scale**, **movement** and **movement speed** are settings.

The settings in the Theme page are those and the accent choice (Square, Tetradic, The theme's).

## How the theme is used

The app's colors are fourteen variables in `app.css`, and a theme is a set of values for them, in three groups:

| Group | Variables | What the app uses them for |
|---|---|---|
| Ground | `--c-base`, `--c-surface`, `--c-overlay`, `--c-hl-low`, `--c-hl-med`, `--c-hl-high` | Base: panels, windows, menus. Surface: the app behind the panels. Overlay: a row under the pointer, a chosen row, buttons. Highlight medium: dividers, borders (`--border`), slider tracks. |
| Text | `--c-text`, `--c-subtle`, `--c-muted` | Words; names of settings, times and hints; what is switched off or offline. |
| Accents | `--c-iris`, `--c-foam`, `--c-gold`, `--c-rose`, `--c-love` | Meaning, the same in every theme: iris main buttons and in a voice channel; foam online, speaking, links; gold away, loud; love live, delete, errors. |

With a pattern behind the app, the ground and text groups are worked out from the gradient (keeping the theme's own steps between them). Gold, rose, foam and iris are a harmony from the gradient; love stays the theme's. The app's variables that are made from these (`--st-online: var(--c-foam)`, `--border`, ...) are said again where the set is, or they would stay made from the theme's colors at the page's root.

## The interface's colors

`apps/desktop/src/lib/patternColors.ts`. Three rules:

- **Nothing inside a panel is touched.** The page gets a set of the app's color variables and nothing else, so every piece of it is drawn exactly as the app draws it. Checked against the page with the pattern off: no element differs in size, shape, spacing or type.
- **The pattern does not decide, the gradient does.** The colors come from the gradient at the heights the panels cover, not from the drawn pixels. Every pattern over one gradient gives exactly the same colors, movement cannot change them, and nothing is read from the canvas: a pass is about a millisecond and runs only when a setting or the layout changes.
- **The theme keeps its feel.** Surface, overlay, the highlights and the words are set as far from the base as the chosen theme has them from its own base. The words are capped (10 to 1 for text, 5 subtle, 3.2 muted; `CAP`), so they are never pure white or black.

The rest:

- **Light or dark words:** the theme's own side, unless the other side is clearly better for this gradient (1.6 times; `LEAN`).
- **Base** (what is solid: menus, windows): the mean of the gradient behind the panels, kept in hue, pushed darker (or lighter) until the words have room.
- **Accents:** four hues in a **square** (90° apart) or a **tetradic** rectangle (0°, 60°, 180°, 240°) on the color wheel, starting from the gradient's own hue (its mean, in Oklab; the theme's iris if the gradient is gray). Gold, rose, foam and iris each keep the lightness and strength the theme gives them and take the hue that is nearest their own, so a switch of theme changes how light and strong they are and can change which hue goes to which. Love (live, delete, errors) is always exactly the theme's. The theme's own accents can still be chosen, to compare, and are what a pattern drawn in the theme's colors gets.
- **Veils, not blocks.** A panel is see-through, so what shows through it is lighter in one place than another, and a solid fill on it (a chosen row, every other message, a text box) would stand out hard. In the panels and on the group icons the steps are veils: a little of the words' side laid over whatever is there, as strong as the theme has that step from its base. The veils are handed to the see-through pieces by a style rule (`--v-…` on the page, taken up by panels, floating boxes and the group icons), not set on each piece, and new panels are marked before the page is next drawn: a panel that has just appeared (the Studio opening, going back) is never shown solid first.
- **The shade behind a dialog follows the colors.** The app's shade (`--scrim`) is black. With dark words on a light set a see-through window over a black shade went dark, with dark words on it. So for a light set the shade is the set's base color at the theme's strength (`--scrim-light` the same way); the shadow round floating boxes keeps the theme's dark one.
- **No panel behind a panel.** Two see-through panels on top of each other blur and dim that place twice. The app has one such pair: the Studio's second widget panel lies behind the preview, which hides it while solid. Here it is hidden while the preview is up and shown once the preview is put away (the app marks it `inert` otherwise).

**A moving pattern after a pause.** A window that is hidden or held up draws no frames. The pattern's clock takes at most a tenth of a second from any one frame, so it goes on from where it was and does not jump ahead by the time it missed.

**The Studio's preview as it closes.** The chat comes back down over the preview and is see-through here, so the preview fades out over the same 260 ms and is not there one moment and gone the next.

**Checked (2026-12-07).** No panel left solid and no two see-through panels overlapping, in: the main page, a voice channel, the polls channel, the Studio with the preview up and put away, back to the main page, the profile menu, group options, and Settings on Profile, Voice, Sound Board, Theme, Hot keys and Plugins. Not checked: movement while switching views, and what needs a real call or stream (video tiles, game share).

**Where words are weakest.** The words are one color for the whole window. On a gradient that runs from dark to light, the end on the words' own side measures low: with no dimming, light words over the pale end of Indigo hour stand 1.3 to 1; at 30% dimming 2.1 to 1. Dimming was taken out for a short while on 2026-12-07 and put back the same day: without it words were clearly harder to read.

Tried and taken out: a set of colors per panel (a panel low on the gradient turned light while the ones above stayed dark); every row, box and button reading the pixels under itself (neighbors in different colors, the app's shapes overridden, shimmer with movement, 30 to 80 ms a pass); colors picked from the gradient's two ends. Solid menus and windows (they read as the old theme beside see-through panels). Accents from the gradient alone, with nothing of the theme (a test switch, not carried into the app). A gradient turned upside down (Flip) and a theme-colored pattern ending in an accent: site-only options, dropped when the code moved into the app.

## The pictures

The pictures fade their marks out under the top edge and above the bottom one. That fade was drawn at first and is taken out: every pattern now runs from edge to edge (fluted glass's ribs stopped short for the same reason).

All twenty are one set: a gradient of five colors from top to bottom with a print effect over it, the effect's marks changing size or kind along the gradient. All twenty can be redrawn; none needs the picture as a texture. None of the pictures moves; the movement here is added.

The pictures carry names, numbers ("07/20") and palette names that look like someone's published set. The effects themselves are ordinary print techniques, and the app names the patterns by effect only. The picture palettes are kept as one of two color choices for comparing; whether to ship those exact palettes is a question for whoever made the set.

| # | Pattern | Redrawn | As a background behind words |
|---|---|---|---|
| 01 | Hatching | Close | Usable with blur. Diagonal lines cross every row of text: about 10 px of blur. |
| 02 | Flow lines | Close in feel; the picture's lines bunch up more | Good. Thin level lines; a light blur is enough. |
| 03 | Film grain | Very close | No shapes; blur removes the grain and leaves the gradient. |
| 04 | Digits | Close | Poor. Text behind text; the blur that makes it readable removes the digits. |
| 05 | Ring halftone | Close | Good with a small blur. |
| 06 | Engraving | Fairly close; the line angles are a guess | Mixed. Busy at the light end, nearly plain at the dark end. |
| 07 | Triangle dots | Mostly; the upside-down triangles at the top are left out | With theme colors only: the picture's palette is too light for the app's text. |
| 08 | LED matrix | Very close | Good with a small blur. The cheapest dot pattern (pure CSS possible). |
| 09 | Hex dots | Close | Good with a small blur. |
| 10 | Fluted glass | Close; real glass also stretches what is behind it | Good. Vertical ribs bother text little. |
| 11 | Wave lines | Close | Good. The calmest line pattern. |
| 12 | Contour bands | Close in feel; the hill shapes are waves, not hand-drawn | Best for the whole app. Large soft shapes; readable with little or no blur. |
| 13 | ASCII | Close | Poor, for the same reason as Digits. |
| 14 | Braille | Close | Good. Small faint dots. |
| 15 | Mezzotint | Fairly close; the picture's specks are rounder | Usable with a small blur. |
| 16 | Diamond dots | Very close | Usable; the bright bottom third is hard on light words. |
| 17 | Bayer dither | Close; the fill at each height is read off by eye | Risky. Sharp 5 px squares shimmer when Windows scales the window (125%, 150%); light palette. |
| 18 | Pixel dither | Close | Poor behind a panel: many colors, muddy under blur. An accent at most. |
| 19 | CRT scanlines | Taken out (2026-12-07) | Its gradient, Shrine gate, is still in the gradient list. |
| 20 | Halftone | Close | Usable with a medium blur; it darkens the ground, which helps light text. |

## What the earlier trials showed

- **The gradients mostly do not suit the app's text as they are.** Most run from dark to pale (cream, peach, pale blue), and the app's text is light (`--c-text`). With colors from the theme every pattern is dark from top to bottom.
- **Fine patterns disappear under blur.** At the pictures' sizes (cells of 5 to 18 px), a 10 px blur leaves only the gradient. If the pattern should still be seen through a panel, it needs a larger scale or less blur.

## Cost

Measured here: one draw of a 1136 by 884 px background takes 0.2 to 12 ms on the 2D canvas, depending on the pattern. That is paid once for a still pattern and again only when the window changes size. Not measured: the graphics card's share in the app's web view beside a game; the notes below are how the web view works, not readings.

- **Still pattern, no blur:** drawn once, then free. Any of them.
- **Still pattern behind the app, panels blur it live (`backdrop-filter`):** free while nothing moves, but the blur is worked out again for a panel on every frame in which something in or under that panel changes: chat scrolling, a video tile, a level bar. With streams or the Studio open that is most of the time, over most of the window. Medium, and it grows with the blur's size and the panel's area.
- **Moving pattern, no blur:** the whole background is redrawn 30 times a second. Medium. Wave lines, flow lines, contour bands, fluted glass and film grain are a few milliseconds a frame; Digits and ASCII are the dearest.
- **Moving pattern behind live-blurred panels:** every frame redraws the background and blurs it again under every panel. Heavy; not something to run beside a game.

So the cheap way in is a still pattern; a moving one behind blurred panels is the dear one.

## Cheaper ways to draw each

The app draws them all on a 2D canvas, as the preview site did, so that they share the same settings. If the cost ever matters, each could be drawn more cheaply (not built):

- **CSS gradients alone** (no canvas, nothing to redraw): LED matrix, film grain (with one small noise picture made once), and flat versions of hatching, ring halftone, hex dots, diamond dots, halftone and fluted glass, where "flat" means the marks keep one size from top to bottom. The growing and shrinking marks of the pictures cannot be done in CSS.
- **SVG:** contour bands (nine paths), wave lines and flow lines (a path a line).
- **Canvas:** everything with marks that change along the gradient or are placed by chance: digits, ASCII, braille, mezzotint, the two dithers, engraving, triangle dots, and the full versions of the ones above.
- **A shader** is not needed for any of them while still. It would be the right tool only for a moving pattern at full window size, and that is the combination to avoid anyway.
