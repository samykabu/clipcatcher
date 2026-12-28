import React from "react";
import ReactDOM from "react-dom/client";
import App, { registerParts } from "./App";
import { startTheme } from "./shell/theme";
import "./styles/index.css";

startTheme();
registerParts();
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
