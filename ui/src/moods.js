// Mood -> hue for the frame's glow. The words match the portrait folders.
export const MOOD_HUE = { bright: 42, calm: 200, soft: 320, smirk: 280, sharp: 0, wide: 160, down: 225 }
export const hueOf = (m) => MOOD_HUE[m] ?? 200
