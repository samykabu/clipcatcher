// The editor's interface to the app. Text and Markdown in, text and Markdown out:
// nothing here calls the backend; the app passes callbacks. See README.md.

export type EditorMode = "visual" | "source";

/** A clip or note offered in the link window under "Another clip". */
export interface ClipChoice {
  /** Shown in the list. */
  title: string;
  /** A second line, such as the folder. */
  detail?: string;
  /** What the link points to, as the reading view understands it: a path relative to this note, such as "../Design/Paper.md". */
  target: string;
}

export interface PictureChoice {
  /** What is written in the Markdown, such as "attachments/mat.png". */
  target: string;
  /** A description for people who cannot see the picture. */
  alt?: string;
}

export interface PictureService {
  /** The address the app serves this picture from, or null when it has none. */
  resolve?(target: string): string | null;
  /** Let the owner choose a picture; the app stores it and says what to write. Without it the Picture tool asks for an address only. */
  pick?(): Promise<PictureChoice | null>;
  /** Store a picture that was pasted or dropped. Without it pasted pictures are ignored. */
  store?(file: File): Promise<PictureChoice | null>;
}

/** What a plugin command may read. Wider inputs need wider permissions, which the app checks before offering the command. */
export type CommandInput = "selection" | "block" | "document";

export interface CommandRequest {
  input: CommandInput;
  /** The text the command works on. */
  text: string;
  /** What kind of block the text is in: "paragraph", "heading", "list", "quote", "code", "table" or "document". */
  block: string;
  direction: "ltr" | "rtl";
  /** Aborted when the owner presses Cancel, after five seconds, or when the editor closes. */
  signal: AbortSignal;
  /** Start the execution timer after the app's permission and options sheets. */
  beginExecution?(): void;
}

/** Exactly one of these, as in plan/plugin-structure.md A5. */
export type CommandResult =
  | { edit: { replace: string } }
  | { edit: { insertAfter: string } }
  | { nothing: string }
  | { error: string };

/** A command a plugin adds to the editor. The app builds these from the plugins' manifests and runs the plugin in `run`. */
export interface PluginCommand {
  /** Unique among all commands, such as "diagrams.make-diagram". */
  id: string;
  /** The plugin, as the owner knows it. */
  plugin: { id: string; name: string };
  label: string;
  /** One of the editor's icon names (see icons.tsx); a puzzle piece otherwise. */
  icon?: string;
  /** More words the slash menu finds it by, in any language. */
  keywords?: string;
  /** Where it is offered. */
  places: readonly ("toolbar" | "slash")[];
  input: CommandInput;
  /** Only the app's command adapter may wait for input before starting the timer. */
  waitsForUser?: boolean;
  run(request: CommandRequest): Promise<CommandResult>;
}

/** A plugin's drawing under a code block of one language. The app owns the frame's content and its safety. */
export interface CodeBlockPreview {
  /** The word after the opening fence, in lower case, such as "diagram". */
  language: string;
  plugin: { id: string; name: string };
  /**
   * Draw `code` into `element`, and again each time `update` is called (at most every 300 ms).
   * The editor draws the border and the "Drawn by" line around the element; the app fills it, for example with its sandboxed frame.
   */
  mount(element: HTMLElement, code: string, context: { theme: "light" | "dark" }): { update(code: string): void; destroy(): void };
}

/** Everything the editor asks of the app. All optional: without a callback, the tool that needs it is not shown. */
export interface EditorHost {
  pictures?: PictureService;
  /** Find clips and notes to link to. Without it the link window has no "Another clip". */
  findClips?(query: string, signal: AbortSignal): Promise<ClipChoice[]>;
  /** Ctrl+click on a link. */
  openLink?(target: string): void;
  commands?: readonly PluginCommand[];
  codeBlockPreviews?: readonly CodeBlockPreview[];
  /** Asked by widgets that need a window drawn by React. */
  ui?: EditorUi;
}

/** Filled in by the React component: how widgets open its windows and messages. */
export interface EditorUi {
  editLink(range: { from: number; to: number }): void;
  editPicture(range: { from: number; to: number }): void;
  say(message: string): void;
}
