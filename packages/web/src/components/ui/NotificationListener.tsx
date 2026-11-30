import { Toast } from "innate-ui";
import { If } from "retend";
import { useRouter } from "retend/router";
import { Icon, type IconName } from "squire-ui";

import { markNotificationRead } from "@/platform/desktopClient";
import type { NotificationRecord } from "@/platform/desktopEvents";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useNotificationChime } from "@/platform/notificationSound";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";
import { routinePath } from "@/scopes/RoutinesScope";

import classes from "./NotificationListener.module.css";

const TOAST_MS = 7000;

const ICONS: Record<NotificationRecord["kind"], IconName> = {
  routine_run_finished: "checkmark",
  routine_run_failed: "alert",
  routine_needs_attention: "alert",
};

const TONES: Record<NotificationRecord["kind"], "neutral" | "success" | "danger"> = {
  routine_run_finished: "success",
  routine_run_failed: "danger",
  routine_needs_attention: "danger",
};

/**
 * Listens for live `notification.created` desktop events, plays the completion
 * chime when unfocused, and shows a clickable in-app toast that opens the run's
 * conversation (or the routine, when it could not start a run) and marks the
 * notification read.
 */
export function NotificationListener() {
  const { showToast } = Toast.useToast();
  const router = useRouter();
  const chime = useNotificationChime();

  onDesktopEvent("notification.created", ({ notification }) => {
    void chime.notify(`notification:${notification.id}`);
    const body = notification.body;
    const openTarget = () => {
      void markNotificationRead(LOCAL_DEVICE, notification.id).catch(() => {});
      const conversation = notification.conversationId;
      void router.navigate(
        conversation === null
          ? routinePath(notification.routineId)
          : `/chat/${encodeURIComponent(conversation)}`,
      );
    };

    void showToast({
      content: (
        <>
          <Toast.Icon>
            <Icon name={ICONS[notification.kind]} />
          </Toast.Icon>
          <Toast.Content>
            <button type="button" class={classes.action} onClick={openTarget}>
              <span class={classes.title}>{notification.title}</span>
              {If(body !== null && body.length > 0, () => (
                <span class={classes.body}>{body}</span>
              ))}
            </button>
          </Toast.Content>
        </>
      ),
      tone: TONES[notification.kind],
      duration: TOAST_MS,
    });
  });

  return null;
}
