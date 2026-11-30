import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import {
  AddRegular,
  CloseRegular,
  Message4Regular,
} from "@mingcute/react/core-regular";
import { FolderGit2Filled } from "@mingcute/react/core-filled";
import { ContextMenu } from "../../shared/ContextMenu";
import { useTabDrag } from "../../shared/useTabDrag";
import type { WorktreeInfo } from "./WorktreeControl";
import type { ChatTabInfo } from "./session-model";

const STATUS_LABEL: Record<ChatTabInfo["status"], string> = {
  working: "Working",
  idle: "Idle",
  done: "Done",
  block: "Blocked",
};

export function ChatTabs({
  hidden,
  tabs,
  activeTabId,
  onSelectTab,
  onNewTab,
  onMoveTab,
  onCloseTab,
  onCloseTabsToRight,
  worktrees,
}: {
  hidden: boolean;
  tabs: ChatTabInfo[];
  activeTabId: string;
  onSelectTab: (id: string) => void;
  onNewTab: () => void;
  onMoveTab: (from: number, to: number) => void;
  onCloseTab: (id: string) => void;
  onCloseTabsToRight: (id: string) => void;
  worktrees?: Record<string, WorktreeInfo>;
}) {
  const { draggingId, dragProps } = useTabDrag(onMoveTab);
  const [menu, setMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const labels = useRef(new Map<string, HTMLButtonElement>());

  const menuIndex = menu ? tabs.findIndex((tab) => tab.id === menu.id) : -1;
  const rightTabs = menuIndex < 0 ? [] : tabs.slice(menuIndex + 1);
  const menuBlocked = rightTabs.some((tab) => tab.running);

  useEffect(() => {
    if (hidden) setMenu(null);
  }, [hidden]);

  function openMenu(id: string, x: number, y: number) {
    setMenu({ id, x, y });
  }

  function openMenuFromKeyboard(event: KeyboardEvent<HTMLButtonElement>, id: string) {
    if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
    event.preventDefault();
    const rect = event.currentTarget.getBoundingClientRect();
    openMenu(id, rect.left + 16, rect.bottom);
  }

  return (
    <header className="view-bar tab-bar" hidden={hidden}>
      <span className="view-bar-icon" aria-hidden="true">
        <Message4Regular size={14} />
      </span>
      <div className="view-tabs" role="tablist" aria-label="Chats">
        {tabs.map((tab) => {
          const info = worktrees?.[tab.id];
          const branch = info?.head?.branch;
          const marker = info?.checkout
            ? `Worktree${branch ? ` · ${branch}` : ""}\n${info.checkout.path}`
            : "";
          return (
            <div
              key={tab.id}
              className={`view-tab${
                tab.id === activeTabId ? " active" : ""
              }${tab.id === draggingId ? " dragging" : ""}`}
              {...dragProps(tab.id)}
              onContextMenu={(event) => {
                event.preventDefault();
                openMenu(tab.id, event.clientX, event.clientY);
              }}
            >
              {!info?.checkout && (
                <span
                  className={`tab-status ${tab.status}`}
                  role="img"
                  aria-label={`Status: ${STATUS_LABEL[tab.status]}`}
                  title={STATUS_LABEL[tab.status]}
                />
              )}
              <button
                ref={(button) => {
                  if (button) labels.current.set(tab.id, button);
                  else labels.current.delete(tab.id);
                }}
                type="button"
                role="tab"
                aria-selected={tab.id === activeTabId}
                aria-haspopup="menu"
                className="view-tab-label"
                title={marker ? `${tab.title}\n${marker}` : tab.title}
                aria-label={marker ? `${tab.title}, worktree, ${STATUS_LABEL[tab.status]}` : undefined}
                onClick={() => onSelectTab(tab.id)}
                onKeyDown={(event) => openMenuFromKeyboard(event, tab.id)}
              >
                {info?.checkout && (
                  <FolderGit2Filled
                    className={`view-tab-worktree ${tab.status}`}
                    size={12}
                    aria-hidden="true"
                  />
                )}
                <span>{tab.title}</span>
              </button>
              <button
                type="button"
                className="view-tab-close"
                onClick={() => onCloseTab(tab.id)}
                disabled={tab.running}
                aria-label={`Close ${tab.title}`}
                title={
                  tab.running
                    ? "Stop the run before closing"
                    : "Close chat"
                }
              >
                <CloseRegular size={11} />
              </button>
            </div>
          );
        })}
      </div>
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          label="Tab actions"
          items={[
            {
              label: "Close tabs to the right",
              disabled: rightTabs.length === 0 || menuBlocked,
              title: menuBlocked ? "Stop the run before closing" : undefined,
              onSelect: () => {
                onCloseTabsToRight(menu.id);
                setMenu(null);
              },
            },
          ]}
          onClose={(restoreFocus) => {
            if (restoreFocus) labels.current.get(menu.id)?.focus();
            setMenu(null);
          }}
        />
      )}
      <button
        type="button"
        className="ghost icon-button view-add"
        onClick={onNewTab}
        aria-label="New chat"
        title="New chat"
      >
        <AddRegular size={14} />
      </button>
    </header>
  );
}
