/**
 * Screenshots of the released app, taken by scripts/portal-shots.sh. They are
 * imported, not served from public/, so their names carry a content hash:
 * nginx lets browsers cache images for a year.
 */
const full = import.meta.glob<string>("../screenshots/*.webp", { eager: true, import: "default" });
const thumbs = import.meta.glob<string>("../screenshots/thumbs/*.webp", { eager: true, import: "default" });

export const screenshot = (name: string): string => full[`../screenshots/${name}.webp`];
export const thumbnail = (name: string): string => thumbs[`../screenshots/thumbs/${name}.webp`];
