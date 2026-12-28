// The one Vite feature this folder uses: the files that match a pattern, bundled with the window.
interface ImportMeta {
  glob<T = unknown>(pattern: string, options: { eager: true; query: string; import: "default" }): Record<string, T>;
}
