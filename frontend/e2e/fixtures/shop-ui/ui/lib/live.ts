// How many of this plugin's desk modules are mounted now (for the leak test).
declare global {
  interface Window {
    __shopui?: number;
  }
}

export function mounted(): () => void {
  window.__shopui = (window.__shopui ?? 0) + 1;
  let done = false;
  return () => {
    if (!done) window.__shopui = (window.__shopui ?? 1) - 1;
    done = true;
  };
}
