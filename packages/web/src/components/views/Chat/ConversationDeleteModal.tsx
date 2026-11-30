import { Cell } from "retend";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import { useChat } from "@/scopes/ChatScope";

/** Confirmation dialog for deleting a conversation from the sidebar or search modal. */
export function ConversationDeleteModal() {
  const {
    pendingDelete,
    deletingConversation,
    deleteConversationError,
    closeDeleteConversation,
    confirmDeleteConversation,
  } = useChat();
  const isOpen = Cell.derived(() => pendingDelete.get() !== null);
  const message = Cell.derived(() => {
    const target = pendingDelete.get();
    if (target === null) return "";
    return `“${target.title}” and its messages will be permanently removed.`;
  });
  const handleOpenChange = (open: boolean) => {
    if (!open) closeDeleteConversation();
  };
  const handleSubmit = () => {
    const target = pendingDelete.peek();
    if (target !== null) confirmDeleteConversation(target);
  };

  return (
    <ConfirmDeleteDialog
      id="conversation-delete-dialog"
      open={isOpen}
      title="Delete this chat?"
      message={message}
      busy={deletingConversation}
      error={deleteConversationError}
      onOpenChange={handleOpenChange}
      onCancel={closeDeleteConversation}
      onConfirm={handleSubmit}
    />
  );
}
