import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { FaArrowLeft, FaCog, FaPen, FaSort, FaSortDown, FaSortUp, FaSync } from "react-icons/fa";
import { Link, useParams } from "react-router";
import useSWR from "swr";
import { twMerge } from "tailwind-merge";
import { type Board, fetchBoards } from "~/api-client/board";
import { DEFAULT_CLIENT_CONFIG, fetchClientConfig } from "~/api-client/client-config";
import { fetchSharedNg, type SharedNgList } from "~/api-client/ng_id";
import { fetchUnsafeThreadIds } from "~/api-client/safe_mode";
import { fetchThreadList, type Thread } from "~/api-client/thread_list";
import { NG_CONFIG_STORAGE_KEY, useNGWords } from "~/contexts/NGWordsContext";
import { useContextMenu } from "~/hooks/useContextMenu";
import { usePullToRefresh } from "~/hooks/usePullToRefresh";
import { useSummarizeEnabled } from "~/hooks/useSummarizeEnabled";
import { useSummarizerSupported } from "~/hooks/useSummarizer";
import { authorIdSearchPath } from "~/utils/authorIdSearch";
import { parseCookie } from "~/utils/cookie";
import { getCanonicalUrl } from "~/utils/metadata";
import { getSelectedTextInElement } from "~/utils/selection";
import {
  buildThreadListSkeletonScript,
  THREAD_LIST_SKELETON_ATTR,
  THREAD_LIST_SKELETON_FALLBACK_MS,
} from "~/utils/threadListSkeleton";
import { NGContextMenu } from "../components/NGContextMenu";
import { NGSettingsLauncher } from "../components/NGSettingsLauncher";
import { PageMetadata } from "../components/PageMetadata";
import { PostThreadLauncher } from "../components/PostThreadLauncher";
import { ThreadSummarizeButton } from "../components/ThreadSummarizeButton";
import type { Route } from "./+types/ThreadListPage";

type SortKey = "responseCount" | "speed" | "creationTime" | "lastUpdated";
type SortOrder = "asc" | "desc";

// Rows SSR'd before hydration; the rest are rendered client-side on mount to cut
// single-threaded SSR render cost. 40 covers the fold up to a 4K portrait display.
// Also the placeholder row count while the SSR'd list is hidden; see utils/threadListSkeleton.ts.
const SSR_INITIAL_ROWS = 40;

const isSafeModeOptedOut = () => parseCookie(document.cookie, "safe_mode") === "off";

// Mounts after the initial hydration are client-side navigations with no SSR markup to match.
let hasHydrated = false;

// In-memory store: survives SPA navigation, resets on hard reload. Never mutated server-side.
let memorySortKey: SortKey | null = null;
let memorySortOrder: SortOrder = "desc";

function useMemorySort() {
  const [sortKey, _setSortKey] = useState<SortKey | null>(memorySortKey);
  const [sortOrder, _setSortOrder] = useState<SortOrder>(memorySortOrder);

  const setSortKey = (k: SortKey | null) => {
    memorySortKey = k;
    _setSortKey(k);
  };
  const setSortOrder = (o: SortOrder) => {
    memorySortOrder = o;
    _setSortOrder(o);
  };

  return { sortKey, sortOrder, setSortKey, setSortOrder };
}

export const headers = (_: Route.HeadersArgs) => {
  return {
    "X-Frame-Options": "DENY",
    "X-Content-Type-Options": "nosniff",
    "Cache-Control": "max-age=5, s-maxage=3",
  };
};

const convertLinuxTimeToDateString = (linuxTime: number): string => {
  const date = new Date(linuxTime * 1000);
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  const hour = String(date.getHours()).padStart(2, "0");
  const minute = String(date.getMinutes()).padStart(2, "0");
  return `${year}/${month}/${day} ${hour}:${minute}`;
};

const calculateThreadSpeed = (
  threadId: number,
  responseCount: number,
  currentTime: number,
): number => {
  const threadCreationTime = threadId * 1000;
  let ageInDays: number;
  if (currentTime - threadCreationTime < 500) {
    ageInDays = 1 / (60 * 60 * 24);
  } else {
    ageInDays = (currentTime - threadCreationTime) / (1000 * 60 * 60 * 24);
  }

  const speed = responseCount / ageInDays;
  return Math.round(speed * 100) / 100;
};

const boardKeyRegex = /^[a-z0-9\-_]{1,63}$/;

export const loader = async ({ params, request, context }: Route.LoaderArgs) => {
  if (!params.boardKey || !boardKeyRegex.test(params.boardKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const baseUrl = context.EDDIST_SERVER_URL ?? import.meta.env.VITE_EDDIST_SERVER_URL;

  const boards = await fetchBoards({ baseUrl });
  if (!boards.some((board) => board.board_key === params.boardKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const url = new URL(request.url);
  const isFull = url.searchParams.get("_v") === "full";
  const safeMode = !isFull;

  const [threadList, clientConfig, unsafeThreadIds, sharedNg] = await Promise.all([
    fetchThreadList(params.boardKey, { baseUrl }),
    fetchClientConfig({ baseUrl }).catch(() => DEFAULT_CLIENT_CONFIG),
    safeMode
      ? fetchUnsafeThreadIds(params.boardKey, { baseUrl })
      : Promise.resolve(new Set<number>()),
    fetchSharedNg(params.boardKey, { baseUrl }),
  ]);

  const enableSafeMode = clientConfig.enable_safe_mode;

  return {
    threadList,
    boards,
    currentTime: Date.now(),
    safeMode: safeMode && enableSafeMode,
    enableSafeMode,
    enableAuthorIdSearch: clientConfig.enable_author_id_search,
    unsafeThreadIds: Array.from(unsafeThreadIds),
    sharedNg,
    eddistData: {
      bbsName: context.BBS_NAME ?? "エッヂ掲示板",
      availableUserRegistration: clientConfig.enable_user_registration,
    },
    canonicalUrl: getCanonicalUrl(context.PUBLIC_BASE_URL, request, `/${params.boardKey}`),
  } satisfies {
    threadList: Thread[];
    boards: Board[];
    currentTime: number;
    safeMode: boolean;
    enableSafeMode: boolean;
    enableAuthorIdSearch: boolean;
    unsafeThreadIds: number[];
    sharedNg: SharedNgList;
    eddistData: {
      bbsName: string;
      availableUserRegistration: boolean;
    };
    canonicalUrl: string;
  };
};

const ThreadListPage = ({
  loaderData: {
    threadList: data,
    boards,
    currentTime,
    safeMode,
    enableSafeMode,
    enableAuthorIdSearch,
    unsafeThreadIds,
    sharedNg,
    eddistData,
    canonicalUrl,
  },
}: Route.ComponentProps) => {
  const params = useParams();
  const boardName =
    boards?.find((board: { board_key: string }) => board.board_key === params.boardKey)?.name ??
    "スレッド一覧";

  const { data: threadList, mutate } = useSWR(
    `${params.boardKey}/subject.txt`,
    () => fetchThreadList(params.boardKey ?? ""),
    {
      fallbackData: data,
      revalidateOnMount: false,
      revalidateIfStale: false,
      revalidateOnFocus: false,
      revalidateOnReconnect: false,
      refreshInterval: 0,
    },
  );

  const { sortKey, sortOrder, setSortKey, setSortOrder } = useMemorySort();
  const [showSortControls, setShowSortControls] = useState(false);
  const [isRefreshing, setIsRefreshing] = useState(false);

  const { config: ngConfig, shouldFilterThread, setSharedNgList } = useNGWords();
  const sharedNgEnabled = ngConfig.sharedNg.enabled;
  useEffect(() => {
    setSharedNgList(sharedNg);
  }, [sharedNg, setSharedNgList]);
  const unsafeSet = useMemo(() => new Set(unsafeThreadIds), [unsafeThreadIds]);
  const [safeModeOptedOut, setSafeModeOptedOut] = useState(
    () => hasHydrated && isSafeModeOptedOut(),
  );
  // Re-read on every loader result so a toggle followed by revalidate() takes effect.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-run when the loader revalidates
  useEffect(() => {
    setSafeModeOptedOut(isSafeModeOptedOut());
  }, [unsafeThreadIds]);
  const clientSafeMode = safeMode && !safeModeOptedOut;

  const sharedMetadentSet = useMemo(
    () => new Set(sharedNg.threadMetadents),
    [sharedNg.threadMetadents],
  );
  const isUnsafe = useCallback(
    (thread: Thread) => safeMode && unsafeSet.has(thread.id),
    [safeMode, unsafeSet],
  );
  const isSharedNg = useCallback(
    (thread: Thread) => thread.authorId !== undefined && sharedMetadentSet.has(thread.authorId),
    [sharedMetadentSet],
  );
  const summarizerSupported = useSummarizerSupported();
  const { enabled: summarizeEnabled, setEnabled: setSummarizeEnabled } = useSummarizeEnabled();
  const { menuState, closeMenu, contextMenuHandlers } = useContextMenu();
  const [contextMenuThread, setContextMenuThread] = useState<Thread | null>(null);
  const [selectedTitleText, setSelectedTitleText] = useState<string | null>(null);
  const capturedSelectionRef = useRef<string | null>(null);

  const handleRefresh = async () => {
    setIsRefreshing(true);
    try {
      await mutate();
    } finally {
      setIsRefreshing(false);
    }
  };

  const {
    isPulling,
    pullDistance,
    isRefreshing: isPullRefreshing,
  } = usePullToRefresh({
    onRefresh: handleRefresh,
    threshold: 80,
    direction: "down",
    enabled: true,
    scrollTarget: "window",
  });

  const handleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortOrder(sortOrder === "asc" ? "desc" : "asc");
    } else {
      setSortKey(key);
      setSortOrder("desc");
    }
  };

  const sortedThreadList = useMemo(() => {
    if (!sortKey) return threadList;

    const sorted = [...threadList].sort((a, b) => {
      let compareValue = 0;

      switch (sortKey) {
        case "responseCount":
          compareValue = a.responseCount - b.responseCount;
          break;
        case "speed":
          compareValue =
            calculateThreadSpeed(a.id, a.responseCount, currentTime) -
            calculateThreadSpeed(b.id, b.responseCount, currentTime);
          break;
        case "creationTime":
          compareValue = a.id - b.id;
          break;
        case "lastUpdated":
          compareValue = threadList.indexOf(a) - threadList.indexOf(b);
          break;
      }

      return sortOrder === "asc" ? compareValue : -compareValue;
    });

    return sorted;
  }, [threadList, sortKey, sortOrder, currentTime]);

  const filteredThreadList = useMemo(() => {
    return sortedThreadList.filter(
      (thread) =>
        !shouldFilterThread(thread) &&
        !(clientSafeMode && unsafeSet.has(thread.id)) &&
        !(sharedNgEnabled && isSharedNg(thread)),
    );
  }, [
    sortedThreadList,
    shouldFilterThread,
    clientSafeMode,
    unsafeSet,
    sharedNgEnabled,
    isSharedNg,
  ]);

  // Collapsed phase is rendered for the default reader (safe mode and shared NG on, no
  // personal NG rules) so SSR and the hydration render match and the cached HTML is shared.
  const ssrBaseList = useMemo(
    () => sortedThreadList.filter((thread) => !isUnsafe(thread) && !isSharedNg(thread)),
    [sortedThreadList, isUnsafe, isSharedNg],
  );
  const ssrRows = ssrBaseList.slice(0, SSR_INITIAL_ROWS);

  const [expanded, setExpanded] = useState(() => hasHydrated);
  useEffect(() => {
    hasHydrated = true;
    setExpanded(true);
  }, []);
  // Reveal the list in the same frame the expanded render (with the opt-out applied) commits.
  useLayoutEffect(() => {
    if (expanded) document.documentElement.removeAttribute(THREAD_LIST_SKELETON_ATTR);
  }, [expanded]);

  const visibleThreadList = expanded ? filteredThreadList : ssrRows;
  const skeletonScript = expanded
    ? null
    : buildThreadListSkeletonScript({
        attr: THREAD_LIST_SKELETON_ATTR,
        storageKey: NG_CONFIG_STORAGE_KEY,
        hasUnsafe: sortedThreadList.some(isUnsafe),
        hasShared: sortedThreadList.some(isSharedNg),
        fallbackMs: THREAD_LIST_SKELETON_FALLBACK_MS,
        rows: ssrRows.map((thread) => [thread.title, thread.authorId ?? null]),
      });

  return (
    <div className="relative pt-16 min-h-screen dark:bg-gray-900 dark:text-gray-100">
      {/* Pull-to-refresh indicator */}
      {(isPulling || isPullRefreshing) && (
        <div
          className="fixed top-16 left-0 right-0 z-40 flex justify-center items-center transition-all duration-200"
          style={{
            paddingTop: isPullRefreshing ? "16px" : `${Math.min(pullDistance / 2, 40)}px`,
          }}
        >
          <div
            className="bg-white dark:bg-gray-800 rounded-full shadow-lg flex items-center justify-center transition-all duration-200"
            style={{
              width: "40px",
              height: "40px",
              transform: `scale(${isPullRefreshing ? 1 : Math.min(pullDistance / 80, 1)})`,
              opacity: isPullRefreshing ? 1 : Math.min(pullDistance / 80, 0.8),
            }}
          >
            <FaSync
              className={twMerge("text-blue-600 text-lg", isPullRefreshing && "animate-spin")}
            />
          </div>
        </div>
      )}

      <header
        className={
          "fixed top-0 left-0 right-0 z-50 bg-white dark:bg-gray-900 shadow-md transition-transform duration-300 transform flex justify-between items-center p-3 lg:p-4"
        }
      >
        <PageMetadata
          title={`${boardName} - ${eddistData.bbsName}`}
          description={`「${boardName}」のスレッド一覧です。`}
          siteName={eddistData.bbsName}
          canonicalUrl={canonicalUrl}
        />
        <Link to="/">
          <FaArrowLeft className="mx-2 mr-4 w-6 h-6" />
        </Link>
        <h1 className="text-2xl lg:text-4xl grow truncate">{boardName}</h1>
        {enableAuthorIdSearch && params.boardKey && (
          <Link
            to={authorIdSearchPath(params.boardKey)}
            className="shrink-0 px-2 py-2 text-sm text-blue-600 hover:underline dark:text-blue-400"
          >
            ID 検索
          </Link>
        )}
        <button
          type="button"
          onClick={handleRefresh}
          disabled={isRefreshing || isPullRefreshing}
          className="hidden lg:flex px-3 py-2 lg:px-4 lg:py-2 mx-1 lg:mx-2 text-sm lg:text-base rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-gray-700 transition-colors items-center gap-1.5 disabled:opacity-50 disabled:cursor-not-allowed"
          title="更新"
        >
          <FaSync
            className={twMerge("w-4 h-4", (isRefreshing || isPullRefreshing) && "animate-spin")}
          />
        </button>
        <NGSettingsLauncher
          enableSafeMode={enableSafeMode}
          summarizerSupported={summarizerSupported}
          summarizeEnabled={summarizeEnabled}
          onSummarizeEnabledChange={setSummarizeEnabled}
          title="NG設定"
          className="px-3 py-2 lg:px-4 lg:py-2 mx-1 lg:mx-2 text-sm lg:text-base rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-gray-700 transition-colors flex items-center gap-1.5"
        >
          <FaCog className="w-4 h-4" />
        </NGSettingsLauncher>
        <button
          type="button"
          onClick={() => setShowSortControls(!showSortControls)}
          className={twMerge(
            "px-3 py-2 lg:px-4 lg:py-2 mx-1 lg:mx-2 text-sm lg:text-base rounded-md border transition-colors flex items-center gap-1.5",
            sortKey
              ? "bg-blue-600 text-white border-blue-600"
              : "bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 border-gray-300 dark:border-gray-600 hover:bg-gray-100 dark:hover:bg-gray-700",
          )}
        >
          <FaSort className="w-4 h-4" />
          <span className="hidden lg:inline">
            {sortKey
              ? `${
                  sortKey === "responseCount"
                    ? "レス数"
                    : sortKey === "speed"
                      ? "勢い"
                      : sortKey === "creationTime"
                        ? "作成"
                        : "更新"
                }${sortOrder === "asc" ? "↑" : "↓"}`
              : "ソート順"}
          </span>
        </button>
        <PostThreadLauncher
          boardKey={params.boardKey ?? ""}
          refetchThreadList={mutate}
          className={twMerge("px-4 py-2 lg:px-6 lg:py-3 mx-2", params.boardKey || "hidden")}
        >
          <FaPen className="lg:mr-3" />
          <span className="lg:block hidden">スレッド作成</span>
        </PostThreadLauncher>
      </header>

      {showSortControls && (
        <div className="bg-white dark:bg-gray-900 border-b border-gray-300 dark:border-gray-700 p-3 flex flex-wrap gap-2 items-center">
          <button
            type="button"
            onClick={() => handleSort("lastUpdated")}
            className={twMerge(
              "px-3 py-1.5 text-sm rounded-md border transition-colors flex items-center gap-1.5",
              sortKey === "lastUpdated"
                ? "bg-blue-600 text-white border-blue-600"
                : "bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 border-gray-300 dark:border-gray-600 hover:bg-gray-100 dark:hover:bg-gray-700",
            )}
          >
            <span>更新日時</span>
            {sortKey === "lastUpdated" && (sortOrder === "asc" ? <FaSortUp /> : <FaSortDown />)}
            {sortKey !== "lastUpdated" && <FaSort className="opacity-30" />}
          </button>
          <button
            type="button"
            onClick={() => handleSort("responseCount")}
            className={twMerge(
              "px-3 py-1.5 text-sm rounded-md border transition-colors flex items-center gap-1.5",
              sortKey === "responseCount"
                ? "bg-blue-600 text-white border-blue-600"
                : "bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 border-gray-300 dark:border-gray-600 hover:bg-gray-100 dark:hover:bg-gray-700",
            )}
          >
            <span>レス数</span>
            {sortKey === "responseCount" && (sortOrder === "asc" ? <FaSortUp /> : <FaSortDown />)}
            {sortKey !== "responseCount" && <FaSort className="opacity-30" />}
          </button>
          <button
            type="button"
            onClick={() => handleSort("speed")}
            className={twMerge(
              "px-3 py-1.5 text-sm rounded-md border transition-colors flex items-center gap-1.5",
              sortKey === "speed"
                ? "bg-blue-600 text-white border-blue-600"
                : "bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 border-gray-300 dark:border-gray-600 hover:bg-gray-100 dark:hover:bg-gray-700",
            )}
          >
            <span>勢い</span>
            {sortKey === "speed" && (sortOrder === "asc" ? <FaSortUp /> : <FaSortDown />)}
            {sortKey !== "speed" && <FaSort className="opacity-30" />}
          </button>
          <button
            type="button"
            onClick={() => handleSort("creationTime")}
            className={twMerge(
              "px-3 py-1.5 text-sm rounded-md border transition-colors flex items-center gap-1.5",
              sortKey === "creationTime"
                ? "bg-blue-600 text-white border-blue-600"
                : "bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 border-gray-300 dark:border-gray-600 hover:bg-gray-100 dark:hover:bg-gray-700",
            )}
          >
            <span>作成日時</span>
            {sortKey === "creationTime" && (sortOrder === "asc" ? <FaSortUp /> : <FaSortDown />)}
            {sortKey !== "creationTime" && <FaSort className="opacity-30" />}
          </button>
          {sortKey && (
            <button
              type="button"
              onClick={() => {
                setSortKey(null);
                setSortOrder("desc");
              }}
              className="px-3 py-1.5 text-sm rounded-md border border-gray-300 dark:border-gray-600 bg-gray-100 dark:bg-gray-700 text-gray-700 dark:text-gray-300 hover:bg-gray-200 dark:hover:bg-gray-600 transition-colors"
            >
              リセット
            </button>
          )}
        </div>
      )}

      {skeletonScript && (
        <>
          <script
            // biome-ignore lint/security/noDangerouslySetInnerHtml: must run before first paint
            dangerouslySetInnerHTML={{ __html: skeletonScript }}
          />
          <div className="thread-list-skeleton flex-col lg:grow" aria-hidden="true">
            {Array.from({ length: SSR_INITIAL_ROWS }, (_, i) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: static placeholder rows
              <div key={i} className="block">
                {i !== 0 && (
                  <div className="border-b border-gray-400 dark:border-gray-600 lg:border-none lg:pt-2"></div>
                )}
                <div className="thread-row">
                  <div className="thread-row-link animate-pulse">
                    <div className="h-5 my-0.5 w-3/4 rounded bg-gray-300 dark:bg-gray-600" />
                    <div className="h-4 my-1 w-1/2 rounded bg-gray-300 dark:bg-gray-600" />
                  </div>
                </div>
              </div>
            ))}
          </div>
        </>
      )}

      <div className="thread-list flex flex-col lg:grow">
        {visibleThreadList.map((thread, i) => (
          <div key={thread.id} className="block">
            {i !== 0 && (
              <div className="border-b border-gray-400 dark:border-gray-600 lg:border-none lg:pt-2"></div>
            )}
            <div className="thread-row">
              <Link
                to={`/${params.boardKey}/${thread.id}`}
                className="thread-row-link"
                data-ng-target="title"
                data-ng-thread-id={thread.id}
                {...contextMenuHandlers}
                onMouseDown={(e) => {
                  if (e.button === 2) {
                    capturedSelectionRef.current = getSelectedTextInElement(e.currentTarget);
                  }
                }}
                onContextMenu={(e) => {
                  const selectedText = capturedSelectionRef.current;
                  capturedSelectionRef.current = null;
                  contextMenuHandlers.onContextMenu(e);
                  setContextMenuThread(thread);
                  setSelectedTitleText(selectedText);
                }}
                onTouchStart={(e) => {
                  const selectedText = getSelectedTextInElement(e.currentTarget);
                  contextMenuHandlers.onTouchStart(e);
                  setContextMenuThread(thread);
                  setSelectedTitleText(selectedText);
                }}
              >
                <div className={summarizerSupported && summarizeEnabled ? "pr-7" : ""}>
                  <span
                    className="break-all"
                    // biome-ignore lint/security/noDangerouslySetInnerHtml: BBS thread title rendered as HTML
                    dangerouslySetInnerHTML={{
                      __html: thread.title,
                    }}
                  />
                  <span> ({thread.responseCount})</span>
                </div>
                <div className="thread-row-meta">
                  <span>{convertLinuxTimeToDateString(thread.id)}</span>
                  {thread.authorId && <span>ID:{thread.authorId}</span>}
                  <span className="text-blue-600 font-semibold">
                    {calculateThreadSpeed(thread.id, thread.responseCount, currentTime)}
                    /day
                  </span>
                </div>
              </Link>
              {summarizerSupported && summarizeEnabled && (
                <div className="absolute top-2 right-2">
                  <ThreadSummarizeButton
                    boardKey={params.boardKey ?? ""}
                    threadId={thread.id}
                    threadTitle={thread.title}
                  />
                </div>
              )}
            </div>
          </div>
        ))}
      </div>

      {menuState.isOpen && contextMenuThread && (
        <NGContextMenu
          x={menuState.x}
          y={menuState.y}
          boardKey={params.boardKey ?? ""}
          onClose={closeMenu}
          actions={[
            {
              label: "新しいタブで開く",
              href: `/${params.boardKey}/${contextMenuThread.id}`,
              target: "_blank",
            },
          ]}
          options={[
            {
              label: selectedTitleText ? "選択したテキスト" : "スレッドタイトル",
              value: selectedTitleText || contextMenuThread.title,
              category: "thread.titles",
            },
            ...(contextMenuThread.authorId
              ? [
                  {
                    label: "スレ投稿者ID",
                    value: contextMenuThread.authorId,
                    category: "thread.authorIds" as const,
                  },
                ]
              : []),
          ]}
        />
      )}
    </div>
  );
};

export default ThreadListPage;
