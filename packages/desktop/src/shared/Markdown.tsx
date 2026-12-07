import {
  createContext,
  memo,
  useContext,
  type ComponentPropsWithoutRef,
} from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { inlineCodeFile, workspaceFileTarget, type FileTarget } from "./file-link";

const InCodeBlock = createContext(false);
const InLink = createContext(false);

type OpenFile = (target: FileTarget) => void;

function MarkdownPre({ children }: ComponentPropsWithoutRef<"pre">) {
  return (
    <pre>
      <InCodeBlock.Provider value>{children}</InCodeBlock.Provider>
    </pre>
  );
}

function MarkdownCode({
  className,
  children,
  onOpenFile,
}: ComponentPropsWithoutRef<"code"> & {
  onOpenFile?: OpenFile;
}) {
  const block = useContext(InCodeBlock);
  const linked = useContext(InLink);
  const target =
    block || linked || !onOpenFile || typeof children !== "string"
      ? null
      : inlineCodeFile(children);
  if (!target) return <code className={className}>{children}</code>;
  return (
    <a
      href={target.path}
      className="file-link"
      title={`Open ${target.path}`}
      onClick={(event) => {
        event.preventDefault();
        onOpenFile?.(target);
      }}
    >
      <code className={className}>{children}</code>
    </a>
  );
}

function MarkdownLink({
  href,
  children,
  onOpenFile,
}: ComponentPropsWithoutRef<"a"> & {
  onOpenFile?: OpenFile;
}) {
  return (
    <a
      href={href}
      onClick={(event) => {
        event.preventDefault();
        if (href && /^https?:\/\//i.test(href)) {
          void openUrl(href).catch(() => {});
          return;
        }
        const target = href ? workspaceFileTarget(href) : null;
        if (target) onOpenFile?.(target);
      }}
    >
      <InLink.Provider value>{children}</InLink.Provider>
    </a>
  );
}

export const MarkdownText = memo(function MarkdownText({
  text,
  compact = false,
  onOpenFile,
}: {
  text: string;
  compact?: boolean;
  onOpenFile?: OpenFile;
}) {
  return (
    <div className={compact ? "markdown compact" : "markdown"}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          a: (props) => <MarkdownLink {...props} onOpenFile={onOpenFile} />,
          code: (props) => <MarkdownCode {...props} onOpenFile={onOpenFile} />,
          pre: MarkdownPre,
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
});
