import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles/app.css";

const SELECTABLE_TEXT_SELECTOR =
  'input:not([type="range"]):not([type="checkbox"]):not([type="radio"]):not([type="button"]):not([type="submit"]):not([type="reset"]):not([type="file"]):not([type="color"]), textarea, [contenteditable="true"], .select-text, .select-all';

// Prevent accidental copy/text selection in macOS WKWebView when clicking pads or dragging knobs/faders
document.addEventListener("selectstart", (event) => {
  const target = event.target;
  const el =
    target instanceof Element
      ? target
      : target instanceof Node
        ? target.parentElement
        : null;
  if (el?.closest(SELECTABLE_TEXT_SELECTOR)) {
    return;
  }
  event.preventDefault();
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
