import { Cell } from "retend";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import { useRoutines } from "@/scopes/RoutinesScope";

/** Confirmation dialog for permanently deleting a routine while keeping its conversations. */
export function RoutineDeleteModal() {
  const { deleteTarget, deleting, cancelDelete, confirmDelete } = useRoutines();
  const isOpen = Cell.derived(() => deleteTarget.get() !== null);
  const message = Cell.derived(() => {
    const target = deleteTarget.get();
    if (target === null) return "";
    return `“${target.routine.name}” will stop running and be removed. Chats it already started stay in your sidebar.`;
  });
  const handleOpenChange = (open: boolean) => {
    if (!open) cancelDelete();
  };

  // The routines page already toasts a failed delete, so the dialog takes no error.
  return (
    <ConfirmDeleteDialog
      id="routine-delete-dialog"
      open={isOpen}
      title="Delete this routine?"
      message={message}
      busy={deleting}
      onOpenChange={handleOpenChange}
      onCancel={cancelDelete}
      onConfirm={confirmDelete}
    />
  );
}
