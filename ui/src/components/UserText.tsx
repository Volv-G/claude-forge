import { chatImagePath } from "../api/client";
import type { ChatImage } from "../api/types";
import { userMarkdown } from "../util/userMarkdown";
import { Markdown } from "./Markdown";

/**
 * A user text (chat message or answer to a question) as markdown, with its `[image-N]` markers
 * replaced by the images inline (`chatId`: whose chat images they are). The one component for it,
 * so code blocks, lists and wrapping look the same everywhere.
 */
export function UserText({ text, images, chatId }: { text: string; images: ChatImage[]; chatId: string }) {
  return <Markdown className="md-user" text={userMarkdown(text, images, (file) => chatImagePath(chatId, file))} />;
}
