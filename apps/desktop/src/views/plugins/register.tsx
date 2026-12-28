// Import once in the window entry: the plugin part's commands. The list of plugins lives in Settings only;
// a command runs where it is asked (the window's runner is mounted by views/search).
import { registerCommand, runCommand } from "../../shell/index";

registerCommand({id:"plugins.open",title:"Manage plugins",group:"Settings",icon:"plug",run:()=>{runCommand("settings.plugins");}});
