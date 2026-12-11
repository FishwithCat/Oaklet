import { useState } from "react";

export function TaskCardComposer({
  sessionId,
  text,
  onChange,
  onSend,
}: {
  sessionId: string;
  text: string;
  onChange: (text: string, sent?: string) => void;
  onSend: (sessionId: string, text: string) => Promise<boolean>;
}) {
  const [sending, setSending] = useState(false);

  async function submit() {
    const trimmed = text.trim();
    if (!trimmed || sending) return;
    setSending(true);
    try {
      if (await onSend(sessionId, trimmed)) onChange("", text);
    } finally {
      setSending(false);
    }
  }

  return (
    <form
      className="queue-card-composer"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
    >
      <textarea
        rows={1}
        value={text}
        placeholder="Add a requirement to this running card…"
        aria-label="Message the running card"
        disabled={sending}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (
            event.key !== "Enter" ||
            event.shiftKey ||
            event.nativeEvent.isComposing ||
            sending
          ) {
            return;
          }
          event.preventDefault();
          void submit();
        }}
      />
      <button
        type="submit"
        className="primary"
        disabled={sending || !text.trim()}
      >
        {sending ? "Sending…" : "Send"}
      </button>
    </form>
  );
}
