import { onSetup } from "retend";
import { useCurrentRoute } from "retend/router";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { isDeviceId, LOCAL_DEVICE } from "@/platform/deviceScope";
import { RoutinesProvider, useRoutines } from "@/scopes/RoutinesScope";

import { RoutineDeleteModal } from "./RoutineDeleteModal";
import { RoutineSheet } from "./RoutineSheet";
import { RoutinesList } from "./RoutinesList";

import classes from "./Routines.module.css";

function RoutinesContent() {
  const { actionError, openById } = useRoutines();
  const route = useCurrentRoute();

  // Open a routine's sheet automatically when navigated to `/settings/routines/:routineId`.
  const syncRouteTarget = () => {
    const current = route.get();
    const rawId = current.params.get("routineId");
    if (!rawId) return;
    const rawDevice = current.query.get("device");
    const device = rawDevice && isDeviceId(rawDevice) ? rawDevice : LOCAL_DEVICE;
    void openById(device, decodeURIComponent(rawId));
  };

  route.listen(syncRouteTarget);
  onSetup(syncRouteTarget);

  return (
    <div class={classes.routinesView}>
      <ErrorToast error={actionError} />
      <RoutinesList />
      <RoutineSheet />
      <RoutineDeleteModal />
    </div>
  );
}

/** The Routines section of Settings: mounts `RoutinesProvider` only while it is shown. */
export function Routines() {
  return (
    <RoutinesProvider>
      <RoutinesContent />
    </RoutinesProvider>
  );
}
