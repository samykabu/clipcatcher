import { createRoot } from "react-dom/client";
import { VaultWindow } from "../src/views/settings";
import { startTheme } from "../src/shell/index";
import "../src/styles/index.css";

startTheme();
createRoot(document.getElementById("root")!).render(<VaultWindow/>);
import { addBlocker } from "../src/shell/api";
Object.assign(window, { addBlocker });
