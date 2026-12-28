// Clips of the open vault. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";
import { noteLocation } from "./session.ts";

/** Clips of a protected folder are remembered by id and folder, in memory: see "protected folders" in session.ts. */
const seen = <T extends { id: string; folder: string; sealed?: true }>(clip: T): T => { noteLocation(clip.id, clip.folder, !!clip.sealed); return clip; };

/** One page of clips, filtered, searched and sorted, with counts. */
export const clipsPage = (input: In<"clips_page">) => call("clips_page", input).then((page) => { page.items.forEach(seen); return page; });
/** Board columns or timeline days of a query, with counts. */
export const clipsGroups = (input: In<"clips_groups">) => call("clips_groups", input);
/** One clip: text, properties, links, pictures, revision. */
export const clipGet = (input: In<"clip_get">) => call("clip_get", input).then(seen);
/** Save text and properties if the file is unchanged. */
export const clipSave = (input: In<"clip_save">) => call("clip_save", input);
/** "Get pictures": copy the clip's web pictures into the vault. */
export const clipPicturesGet = (input: In<"clip_pictures_get">) => call("clip_pictures_get", input);
/** New own note. */
export const clipCreate = (input: In<"clip_create">) => call("clip_create", input).then(seen);
/** Clip a page from its address, without the browser. */
export const clipFromAddress = (input: In<"clip_from_address">) => call("clip_from_address", input).then(seen);
/** Mark clips read or unread. */
export const clipsMark = (input: In<"clips_mark">) => call("clips_mark", input);
/** Move clips to a folder. */
export const clipsMoveTo = (input: In<"clips_move_to">) => call("clips_move_to", input).then(result => {
  for (const id of result.moved) noteLocation(id, input.folder);
  return result;
});
/** Delete clips; kept 30 days, with undo. */
export const clipsRemove = (input: In<"clips_remove">) => call("clips_remove", input);
/** Bring deleted clips back. */
export const clipsRemoveUndo = (input: In<"clips_remove_undo">) => call("clips_remove_undo", input);
/** Set or clear the category; also accepts a suggestion. */
export const clipsSetCategory = (input: In<"clips_set_category">) => call("clips_set_category", input);
/** Say no to the suggested category. */
export const clipSuggestionDismiss = (input: In<"clip_suggestion_dismiss">) => call("clip_suggestion_dismiss", input);
/** Remember how far a clip was read. */
export const clipProgressSet = (input: In<"clip_progress_set">) => call("clip_progress_set", input);
/** Show the clip's file in Explorer. */
export const clipShowInFolder = (input: In<"clip_show_in_folder">) => call("clip_show_in_folder", input);
/** Put a picture beside a clip, for the editor. */
export const clipPictureAdd = (input: In<"clip_picture_add">) => call("clip_picture_add", input);
/** Save a plain copy of a picture where the owner chose. */
export const clipPictureSaveCopy = (input: In<"clip_picture_save_copy">) => call("clip_picture_save_copy", input);
/** Show the deleted clips folder. */
export const trashReveal = (input: In<"trash_reveal">) => call("trash_reveal", input);
/** Every tag with its number of clips. */
export const tagsList = (input: In<"tags_list">) => call("tags_list", input);
/** Markdown notes the app did not make. */
export const otherNotes = (input: In<"other_notes">) => call("other_notes", input);
/** Read one such note. It is never changed. */
export const otherNoteGet = (input: In<"other_note_get">) => call("other_note_get", input);
