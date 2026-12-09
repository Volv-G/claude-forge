import { RowMenu } from "./RowMenu";
import { copyToClipboard } from "../../util/codeCopy";
import { insertIntoChat, projectRef } from "../../util/projectRef";
import { showToast } from "../../util/toast";

/**
 * Small control next to a project's name: copy the name or id, or quote a reference to the project in the visible chat
 * input (copied instead, with a toast, when no chat input is visible). Clicks never reach the card or row around it.
 */
export function ProjectRefMenu({ name, id }: { name: string; id: string }) {
  const copy = async (text: string, what: string) => showToast((await copyToClipboard(text)) ? `Copied ${what}` : `Could not copy the ${what}`);
  const quote = async () => {
    const ref = projectRef(name, id);
    if (insertIntoChat(ref)) return;
    showToast((await copyToClipboard(ref)) ? `No chat input is visible: copied ${ref} instead` : "No chat input is visible and copying failed");
  };
  return (
    <span className="project-ref" onClick={(e) => e.stopPropagation()}>
      <RowMenu
        label={`Project ${name}: copy or quote`}
        glyph="❐"
        items={[
          { key: "copy-name", text: "Copy name", onSelect: () => void copy(name, "project name") },
          { key: "copy-id", text: "Copy id", onSelect: () => void copy(id, "project id") },
          { key: "quote", text: "Quote in chat", onSelect: () => void quote() },
        ]}
      />
    </span>
  );
}
