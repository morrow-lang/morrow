// Number formatting and small timing helpers.

export function fmtInt(n) {
  return Number(n).toLocaleString("en-US");
}

export function fmtMs(ms) {
  if (ms < 0.01) return `${(ms * 1000).toFixed(1)} µs`;
  if (ms < 10) return `${ms.toFixed(2)} ms`;
  return `${ms.toFixed(1)} ms`;
}

export function fmtBytes(n) {
  if (n < 1024) return `${fmtInt(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}

export function plural(count, word) {
  return `${fmtInt(count)} ${word}${count === 1 ? "" : "s"}`;
}

export function debounce(fn, ms) {
  let timer = 0;
  return (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), ms);
  };
}

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Read a whole number from an input and keep it inside [min, max].
export function clampInt(text, fallback, min, max) {
  const value = Math.floor(Number(text));
  if (!Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, value));
}

// Copy text and briefly confirm on the button. Resolves true when the copy worked.
export async function copyText(button, text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    return false;
  }
  const previous = button.textContent;
  button.textContent = "Copied";
  setTimeout(() => { button.textContent = previous; }, 1300);
  return true;
}
