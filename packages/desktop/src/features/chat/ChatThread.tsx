import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  ArrowRightRegular,
  CloseRegular,
  FileRegular,
  LoadingRegular,
  PencilRegular,
} from "@mingcute/react/core-regular";
import { ImageLightbox } from "../../shared/ImageLightbox";
import { MarkdownText } from "../../shared/Markdown";
import { errorText } from "../../shared/error-text";
import type { FileTarget } from "../../shared/file-link";
import type { SentAttachment } from "./attachments";
import type { PendingInput } from "./session-model";
import { ProcessGroup } from "./Process";
import { toBlocks, type Item } from "./chat-model";
import type { ApprovalChoice, ToolItem } from "./process-model";
import { PlanCard } from "./PlanCard";
import { latestPlanVersion, type PlanBaseline, type PlanCompareData } from "./plan-model";

type ImageAttachment = Extract<SentAttachment, { kind: "image" }>;

function isImage(attachment: SentAttachment): attachment is ImageAttachment {
  return attachment.kind === "image";
}

function resizeMessageEditor(textarea: HTMLTextAreaElement) {
  textarea.style.height = "auto";
  textarea.style.height = `${textarea.scrollHeight}px`;
}

function UserMessage({
  text,
  attachments,
  onPreview,
  onRemove,
  editor,
}: {
  text: string;
  attachments: SentAttachment[];
  onPreview: (attachment: ImageAttachment) => void;
  onRemove?: () => void;
  editor?: ReactNode;
}) {
  const images = attachments.filter(isImage);
  const files = attachments.filter((attachment) => attachment.kind === "file");
  const imagePreviews = images.length > 0 && (
    <div className="message-images">
      {images.map((attachment, index) => (
        <button
          key={`${attachment.name}-${index}`}
          type="button"
          className="message-image"
          aria-label={`Preview ${attachment.name}`}
          title="Preview image"
          onClick={() => onPreview(attachment)}
        >
          <img src={attachment.thumbnail} alt={attachment.name} />
        </button>
      ))}
    </div>
  );
  return (
    <>
      {!onRemove && imagePreviews}
      {(text || files.length > 0 || onRemove || editor) && (
        <div className="bubble">
          {onRemove && (
            <button
              type="button"
              className="icon-button pending-remove"
              aria-label="Remove queued message"
              onClick={onRemove}
            >
              <CloseRegular size={14} aria-hidden="true" />
            </button>
          )}
          {onRemove && imagePreviews}
          {files.length > 0 && (
            <div className="bubble-attachments">
              {files.map((attachment, index) => (
                <span className="bubble-file" key={`${attachment.name}-${index}`}>
                  <FileRegular size={12} aria-hidden="true" />
                  <span className="bubble-file-name">{attachment.name}</span>
                </span>
              ))}
            </div>
          )}
          {editor ?? (text && <div className="bubble-text">{text}</div>)}
        </div>
      )}
    </>
  );
}

export function ChatThread({
  sessionId,
  items,
  running,
  compacting,
  pushing,
  activeRunId,
  onEditMessage,
  onApproval,
  onConfirmPlan,
  onRevisePlan,
  onCheckPlanBaseline,
  onLoadPlanCompare,
  onCancelPush,
  onOpenFile,
  onOpenTask,
  readOnly = false,
}: {
  sessionId: string;
  items: Item[];
  running: boolean;
  compacting: boolean;
  pushing: boolean;
  activeRunId: string | null;
  onEditMessage: (seq: number, text: string) => Promise<void>;
  onApproval: (item: ToolItem, choice: ApprovalChoice) => void;
  onConfirmPlan: (version: number) => Promise<boolean>;
  onRevisePlan: (version: number) => void;
  onCheckPlanBaseline: (version: number) => Promise<PlanBaseline>;
  onLoadPlanCompare: (version: number, viewId: string) => Promise<PlanCompareData>;
  onCancelPush: () => void;
  onOpenFile: (target: FileTarget) => void;
  onOpenTask?: (taskId: string) => void;
  /** Embedded card records hide edits, retries, and plan actions. */
  readOnly?: boolean;
}) {
  const [preview, setPreview] = useState<ImageAttachment | null>(null);
  const [edit, setEdit] = useState<{ seq: number; text: string; error: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const threadRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const editWarningId = useId();
  const busy = running || compacting;

  useLayoutEffect(() => {
    if (editorRef.current) resizeMessageEditor(editorRef.current);
  }, [edit?.seq, edit?.text]);

  useLayoutEffect(() => {
    const textarea = editorRef.current;
    if (!textarea) return;
    textarea.focus();
    const end = textarea.value.length;
    textarea.setSelectionRange(end, end);

    let frame = 0;
    let width: number | undefined;
    const observer = new ResizeObserver(([{ contentRect }]) => {
      if (width === contentRect.width) return;
      width = contentRect.width;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => resizeMessageEditor(textarea));
    });
    observer.observe(textarea);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [edit?.seq]);

  function cancelEdit(seq: number) {
    setEdit(null);
    requestAnimationFrame(() => {
      threadRef.current
        ?.querySelector<HTMLButtonElement>(`[data-seq="${seq}"] .message-edit-button`)
        ?.focus();
    });
  }

  async function submitEdit(seq: number, text: string) {
    setSaving(true);
    try {
      await onEditMessage(seq, text.trim());
      setEdit(null);
    } catch (error) {
      setEdit({ seq, text, error: errorText(error) });
    } finally {
      setSaving(false);
    }
  }

  const blocks = toBlocks(items);
  const latestVersion = latestPlanVersion(items);
  let lastProcessBlock = -1;
  for (let index = blocks.length - 1; index >= 0; index -= 1) {
    if (blocks[index]?.kind === "process") {
      lastProcessBlock = index;
      break;
    }
  }

  return (
    <div ref={threadRef} className="thread" aria-live="polite">
      {blocks.map((block, blockIndex) => {
        if (block.kind === "process") {
          return (
            <ProcessGroup
              key={
                block.items[0]?.seq === undefined
                  ? `process-local-${block.start}`
                  : `process-${block.items[0].seq}`
              }
              seq={block.items[0]?.seq}
              items={block.items}
              live={
                running && blockIndex === lastProcessBlock && block.items[0]?.runId === activeRunId
              }
              onApproval={onApproval}
            />
          );
        }

        const item = block.item;
        if (item.kind === "user") {
          const seq = item.seq;
          const editor = edit?.seq === seq ? edit : null;
          const attachments = item.attachments ?? [];
          const message = (
            <UserMessage
              text={item.text}
              attachments={attachments}
              onPreview={setPreview}
              editor={
                editor && (
                  <div className="bubble-text message-edit-text" data-value={editor.text}>
                    <textarea
                      aria-label="Edit message"
                      aria-describedby={editWarningId}
                      ref={editorRef}
                      rows={1}
                      cols={1}
                      value={editor.text}
                      readOnly={saving}
                      onChange={(event) =>
                        setEdit({ ...editor, text: event.target.value, error: "" })
                      }
                      onKeyDown={(event) => {
                        if (event.key === "Escape" && !event.nativeEvent.isComposing && !saving) {
                          event.preventDefault();
                          event.stopPropagation();
                          cancelEdit(editor.seq);
                        }
                      }}
                    />
                  </div>
                )
              }
            />
          );
          return (
            <div
              className="msg user"
              key={item.seq === undefined ? `user-local-${block.index}` : `user-${item.seq}`}
              data-seq={item.seq}
            >
              {editor ? (
                <form
                  className="message-editor"
                  onSubmit={(event) => {
                    event.preventDefault();
                    if (!saving && !busy && (editor.text.trim() || attachments.length > 0)) {
                      void submitEdit(editor.seq, editor.text);
                    }
                  }}
                >
                  {message}
                  <p id={editWarningId}>
                    Resending replaces this message and removes everything that follows it in this
                    chat.
                  </p>
                  {editor.error && (
                    <p className="message-edit-error" role="alert">
                      {editor.error}
                    </p>
                  )}
                  <div className="message-edit-actions">
                    <button
                      type="button"
                      className="ghost"
                      disabled={saving}
                      onClick={() => cancelEdit(editor.seq)}
                    >
                      Cancel
                    </button>
                    <button
                      type="submit"
                      className="primary"
                      disabled={saving || busy || (!editor.text.trim() && attachments.length === 0)}
                    >
                      {saving ? "Sending…" : "Save and resend"}
                    </button>
                  </div>
                </form>
              ) : (
                <>
                  {message}
                  {!readOnly && seq !== undefined && (
                    <button
                      type="button"
                      className="icon-button message-edit-button"
                      aria-label="Edit message"
                      title="Edit message"
                      disabled={busy || edit !== null}
                      onClick={() => setEdit({ seq, text: item.text, error: "" })}
                    >
                      <PencilRegular size={15} aria-hidden="true" />
                    </button>
                  )}
                </>
              )}
            </div>
          );
        }
        if (item.kind === "assistant") {
          return (
            <div
              className="msg assistant"
              key={
                item.seq === undefined ? `assistant-local-${block.index}` : `assistant-${item.seq}`
              }
              data-seq={item.seq}
            >
              <div className="bubble">
                <MarkdownText text={item.text} onOpenFile={onOpenFile} />
              </div>
            </div>
          );
        }
        if (item.kind === "plan") {
          if (readOnly) return null;
          return (
            <PlanCard
              key={
                item.seq === undefined
                  ? `${sessionId}:plan-local-${block.index}`
                  : `${sessionId}:plan-${item.seq}`
              }
              plan={item}
              latestVersion={latestVersion}
              running={running}
              onConfirm={onConfirmPlan}
              onRevise={() => onRevisePlan(item.version)}
              onCheckBaseline={onCheckPlanBaseline}
              onLoadCompare={onLoadPlanCompare}
              onOpenFile={onOpenFile}
            />
          );
        }
        if (item.kind !== "notice") return null;
        const taskId = item.taskId;
        return (
          <div
            className={`notice ${item.tone}`}
            key={item.seq === undefined ? `notice-local-${block.index}` : `notice-${item.seq}`}
            data-seq={item.seq}
          >
            {taskId && onOpenTask ? (
              <button
                type="button"
                className="notice-link"
                title="Open task in Queue"
                onClick={() => onOpenTask(taskId)}
              >
                {item.text}
                <ArrowRightRegular size={11} aria-hidden="true" />
              </button>
            ) : (
              item.text
            )}
          </div>
        );
      })}
      {pushing && (
        <div className="notice notice-inline" role="status">
          <LoadingRegular size={12} className="spin" aria-hidden="true" />
          <span>Preparing task…</span>
          <button
            type="button"
            className="notice-cancel"
            aria-label="Cancel task creation"
            title="Cancel task creation"
            onClick={onCancelPush}
          >
            <CloseRegular size={13} aria-hidden="true" />
          </button>
        </div>
      )}
      {compacting && (
        <div className="notice" role="status">
          Compacting context…
        </div>
      )}
      <div />
      {preview && (
        <ImageLightbox
          src={preview.thumbnail}
          alt={preview.name}
          onClose={() => setPreview(null)}
        />
      )}
    </div>
  );
}

export function PendingMessages({
  sessionId,
  pending,
  onRemovePending,
}: {
  sessionId: string;
  pending: PendingInput[];
  onRemovePending: (sessionId: string, pendingId: string) => void;
}) {
  const [preview, setPreview] = useState<ImageAttachment | null>(null);
  return (
    <section className="pending-messages" aria-label="Queued messages" aria-live="polite">
      <div className="thread">
        {pending.map((input) => (
          <div className="msg user pending" key={input.id}>
            <UserMessage
              text={input.text}
              attachments={input.attachments ?? []}
              onPreview={setPreview}
              onRemove={() => onRemovePending(sessionId, input.id)}
            />
          </div>
        ))}
      </div>
      {preview && (
        <ImageLightbox
          src={preview.thumbnail}
          alt={preview.name}
          onClose={() => setPreview(null)}
        />
      )}
    </section>
  );
}
