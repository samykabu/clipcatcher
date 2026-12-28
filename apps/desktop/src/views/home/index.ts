// Home: registered by views/clips/index.ts with the rest of the library part.
import { registerCommand, registerPage, shell } from "../../shell/index";
import { HomePage } from "./HomePage";
import "./home.css";

export function registerHome() {
  registerPage<{ minutes?: number }>({ id: "home.home", title: "Home", icon: "today", component: HomePage, ribbon: { order: 10, label: "Home" }, start: { order: 10, label: "Open Home" } });
  registerCommand({ id: "home.open", title: "Open Home", group: "Go to", run: () => { shell.open("home.home"); } });
}
