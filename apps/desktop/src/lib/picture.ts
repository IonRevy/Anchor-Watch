/**
 * A picture the user chose, made what the app keeps and sends to friends: scaled down
 * to fit its kind (never up) and encoded as WebP. Nothing of the original file but its
 * pixels is kept.
 */

export interface PictureKind {
  /** The widest and tallest the picture may be, in pixels. */
  max: number;
  /** A square cut from the middle, rather than the whole picture. */
  square: boolean;
}

/** The round profile picture. */
export const AVATAR: PictureKind = { max: 256, square: true };
/** A group's icon: shown small beside the group, and sent to every member. */
export const GROUP_ICON: PictureKind = { max: 64, square: true };
/** The header: the band behind the profile, and the background of the card others see. */
export const HEADER: PictureKind = { max: 1028, square: false };

/** The size a `width` x `height` picture is saved at, and the part of it that is kept. */
export function fit(width: number, height: number, { max, square }: PictureKind) {
  const sw = square ? Math.min(width, height) : width;
  const sh = square ? sw : height;
  const scale = Math.min(1, max / Math.max(sw, sh));
  return {
    sx: (width - sw) / 2,
    sy: (height - sh) / 2,
    sw,
    sh,
    width: Math.max(1, Math.round(sw * scale)),
    height: Math.max(1, Math.round(sh * scale)),
  };
}

export async function toWebp(file: Blob, kind: PictureKind): Promise<Blob> {
  const img = await createImageBitmap(file).catch(() => {
    throw new Error('That file is not a picture this app can read.');
  });
  try {
    const f = fit(img.width, img.height, kind);
    const canvas = new OffscreenCanvas(f.width, f.height);
    const ctx = canvas.getContext('2d')!;
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(img, f.sx, f.sy, f.sw, f.sh, 0, 0, f.width, f.height);
    const blob = await canvas.convertToBlob({ type: 'image/webp', quality: 0.9 });
    // A web view that cannot encode WebP hands back a PNG instead of failing.
    if (blob.type !== 'image/webp') throw new Error('This PC could not save the picture as WebP.');
    return blob;
  } finally {
    img.close();
  }
}
