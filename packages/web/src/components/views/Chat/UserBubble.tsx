import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import { Collapsible } from "./Collapsible";
import { Markdown } from "./Markdown";

import classes from "./Chat.module.css";

interface UserBubbleProps {
  text: string;
}

/**
 * A message from the user in a bubble. The bubble sizes to its contents, so short messages hug
 * their text and long ones stop at the cap. Collapsible measures the rendered message before the
 * first paint, so "Show more" never appears late.
 */
export function UserBubble(props: UserBubbleProps) {
  const { text } = props;
  const { selected } = useChat();
  const device = selected.peek()?.device ?? LOCAL_DEVICE;

  return (
    <div class={classes.userBubble}>
      <Collapsible>
        <div class={classes.messageText}>
          <Markdown text={text} device={device} class={classes.userMarkdown} />
        </div>
      </Collapsible>
    </div>
  );
}
