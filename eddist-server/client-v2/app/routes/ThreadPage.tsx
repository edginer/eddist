import React, { useEffect, useMemo, useRef, useState } from "react";
import { FaArrowLeft, FaCog, FaPen, FaSync } from "react-icons/fa";
import { data, Link, useParams } from "react-router";
import useSWR from "swr";
import { twMerge } from "tailwind-merge";
import { type Board, fetchBoards } from "~/api-client/board";
import { DEFAULT_CLIENT_CONFIG, fetchClientConfig } from "~/api-client/client-config";
import { fetchSharedNg, type SharedNgList } from "~/api-client/ng_id";
import { fetchUnsafeThreadIds } from "~/api-client/safe_mode";
import {
  type BodyAnchorPart,
  convertThreadTextToResponseList,
  fetchThread,
  fetchThreadText,
  type Response,
} from "~/api-client/thread";
import { useNGWords } from "~/contexts/NGWordsContext";
import { useContextMenu } from "~/hooks/useContextMenu";
import { usePullToRefresh } from "~/hooks/usePullToRefresh";
import { authorIdSearchPath, isTodayAuthorId, todayJst } from "~/utils/authorIdSearch";
import { decodeNumericCharRefs } from "~/utils/charRefs";
import { getCanonicalUrl, toMetaText } from "~/utils/metadata";
import { FloatingNGButton } from "../components/FloatingNGButton";
import { NGContextMenu } from "../components/NGContextMenu";
import { NGSettingsLauncher } from "../components/NGSettingsLauncher";
import { PageMetadata } from "../components/PageMetadata";
import { PostResponseLauncher } from "../components/PostResponseLauncher";
import type { Route } from "./+types/ThreadPage";

// SSR/hydrate this many leading res; the client fills the rest by refetching the
// full .dat on mount. Kept small so the hydration payload is a bounded prefix, not
// the whole thread — the tradeoff is that res beyond it appear once that fetch lands.
const SSR_INITIAL_RES = 50;

export const headers = ({ loaderHeaders }: Route.HeadersArgs) => {
  const responseCount = parseInt(loaderHeaders.get("X-Response-Count") ?? "0", 10);
  const sMaxAge = responseCount > 100 ? 300 : 30;
  return {
    "X-Frame-Options": "DENY",
    "X-Content-Type-Options": "nosniff",
    "Cache-Control": `max-age=15, s-maxage=${sMaxAge}`,
  };
};

export const loader = async ({ params, context, request }: Route.LoaderArgs) => {
  if (!params.boardKey || !params.threadKey) {
    throw new Error("Invalid parameters");
  }

  const boardKeyRegex = /^[a-z0-9\-_]{1,63}$/;
  if (!boardKeyRegex.test(params.boardKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const threadKeyRegex = /^\d{10}$/;
  if (!threadKeyRegex.test(params.threadKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const baseUrl = context.EDDIST_SERVER_URL ?? import.meta.env.VITE_EDDIST_SERVER_URL;

  const boards = await fetchBoards({ baseUrl });
  if (!boards.some((board) => board.board_key === params.boardKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const [threadResult, clientConfig, unsafeThreadIds, sharedNg] = await Promise.all([
    fetchThreadText(params.boardKey ?? "", params.threadKey ?? "", { baseUrl }),
    fetchClientConfig({ baseUrl }).catch(() => DEFAULT_CLIENT_CONFIG),
    fetchUnsafeThreadIds(params.boardKey, { baseUrl }),
    fetchSharedNg(params.boardKey, { baseUrl }),
  ]);

  // Ship only the first SSR_INITIAL_RES lines; the parser maps each non-empty line to
  // one response. The full line count still drives the cache-TTL header.
  const lines = threadResult.text.split("\n").filter((x) => x !== "");
  const initialText = lines.slice(0, SSR_INITIAL_RES).join("\n");

  return data(
    {
      threadText: initialText,
      threadRedirected: threadResult.redirected,
      noIndex: unsafeThreadIds.has(Number(params.threadKey)),
      boards,
      enableSafeMode: clientConfig.enable_safe_mode ?? false,
      enableAuthorIdSearch: clientConfig.enable_author_id_search,
      sharedNg,
      eddistData: {
        bbsName: context.BBS_NAME ?? "エッヂ掲示板",
        availableUserRegistration: clientConfig.enable_user_registration,
      },
      canonicalUrl: getCanonicalUrl(
        context.PUBLIC_BASE_URL,
        request,
        `/${params.boardKey}/${params.threadKey}`,
      ),
    } satisfies {
      threadText: string;
      threadRedirected: boolean;
      noIndex: boolean;
      boards: Board[];
      enableSafeMode: boolean;
      enableAuthorIdSearch: boolean;
      sharedNg: SharedNgList;
      eddistData: {
        bbsName: string;
        availableUserRegistration: boolean;
      };
      canonicalUrl: string;
    },
    {
      status: threadResult.redirected ? 410 : 200,
      headers: { "X-Response-Count": String(lines.length) },
    },
  );
};

const lastResponseDate = (responses: Response[]): Date | undefined => {
  if (responses.length === 0) return undefined;
  const lastResponse = responses[responses.length - 1];
  // Date format is 2025/06/01(日) 15:36:48.602
  const dateParts = lastResponse.date.split(" ");
  const dateStr = dateParts[0].replace(/\(.+\)/, ""); // Remove day of the week
  const timeStr = dateParts[1].split(".")[0]; // Remove milliseconds
  const fullDateStr = `${dateStr} ${timeStr}`;
  return new Date(fullDateStr);
};

const diffFromNow = (date: Date): number => {
  const now = new Date();
  return Math.floor((now.getTime() - date.getTime()) / 1000); // Return difference in seconds
};

interface Popup {
  id: number;
  x: number;
  y: number;
  posts: Response[];
  ref: React.RefObject<HTMLDivElement | null>;
}

// Set maximum width and height for popups
const MAX_POPUP_WIDTH_DESKTOP = "90vw";
const MAX_POPUP_WIDTH_MOBILE = "95vw";
const MAX_POPUP_HEIGHT_MOBILE = "calc(90vh - 50px)";
const MOBILE_BREAKPOINT = 768; // Tailwind's default mobile breakpoint

const Meta = ({
  bbsName,
  threadName,
  canonicalUrl,
  noIndex,
}: {
  bbsName: string;
  threadName: string;
  canonicalUrl: string;
  noIndex: boolean;
}) => {
  const metaThreadName = toMetaText(threadName || "スレッド");
  const title = `${metaThreadName} - ${bbsName}`;

  return (
    <PageMetadata title={title} noIndex={noIndex} siteName={bbsName} canonicalUrl={canonicalUrl} />
  );
};

const ThreadPage = ({
  loaderData: {
    boards,
    threadText,
    threadRedirected,
    enableSafeMode,
    enableAuthorIdSearch,
    sharedNg,
    eddistData,
    canonicalUrl,
    noIndex,
  },
}: Route.ComponentProps) => {
  const params = useParams();

  // Parse the raw .dat here (runs on both SSR render and client hydration) so the
  // hydration payload carries only the compact text, not the expanded structure.
  const thread = useMemo(
    () => ({ ...convertThreadTextToResponseList(threadText), redirected: threadRedirected }),
    [threadText, threadRedirected],
  );

  const [popups, setPopups] = useState<Popup[]>([]);
  const popupCounter = useRef(0);

  useEffect(() => {
    const htmlEl = document.documentElement;
    const originalOverflow = htmlEl.style.overflow;
    const originalPaddingRight = htmlEl.style.paddingRight;

    if (popups.length > 0) {
      const scrollbarWidth = window.innerWidth - htmlEl.clientWidth;
      if (scrollbarWidth > 0) {
        htmlEl.style.paddingRight = `${scrollbarWidth}px`;
      }
      htmlEl.style.overflow = "hidden";
    } else {
      htmlEl.style.overflow = originalOverflow;
      htmlEl.style.paddingRight = originalPaddingRight;
    }

    return () => {
      htmlEl.style.overflow = originalOverflow;
      htmlEl.style.paddingRight = originalPaddingRight;
    };
  }, [popups.length]);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (popups.length === 0) return;
      const top = popups[popups.length - 1];
      if (top.ref.current && !top.ref.current.contains(e.target as Node)) {
        setPopups((p) => p.slice(0, -1));
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    return () => document.removeEventListener("mousedown", handleClickOutside);
  }, [popups]);

  const openPopup = (e: React.MouseEvent, indices: number[]) => {
    if (indices.length === 0) return;

    let x: number, y: number;
    const isMobile = window.innerWidth < MOBILE_BREAKPOINT;

    if (isMobile) {
      x = window.innerWidth * 0.025;
      y = window.innerHeight * 0.05;
    } else {
      x = Math.min(e.clientX - 10, window.innerWidth - 300);
      y = Math.min(e.clientY - 10, window.innerHeight - 300);
    }

    const ref = React.createRef<HTMLDivElement>();
    const postsByIndices = indices
      .filter((i) => i >= 0 && i < posts.responses.length)
      .map((i) => posts.responses[i]);
    setPopups((prev) => [
      ...prev,
      { id: ++popupCounter.current, x, y, posts: postsByIndices, ref },
    ]);
  };

  const [expandedNGPosts, setExpandedNGPosts] = useState<Set<number>>(new Set());
  const [isRefreshing, setIsRefreshing] = useState(false);

  const { shouldFilterResponse, setSharedNgList } = useNGWords();
  useEffect(() => {
    setSharedNgList(sharedNg);
  }, [sharedNg, setSharedNgList]);
  const { menuState, closeMenu, contextMenuHandlers } = useContextMenu();
  const [contextMenuResponse, setContextMenuResponse] = useState<Response | null>(null);
  const [contextMenuType, setContextMenuType] = useState<"authorId" | "name" | null>(null);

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
    direction: "up",
    enabled: popups.length === 0,
    scrollTarget: "window",
  });

  const { data: posts, mutate } = useSWR(
    `${params.boardKey}/dat/${params.threadKey}.dat`,
    () => fetchThread(params.boardKey ?? "", params.threadKey ?? ""),
    {
      fallbackData: thread,
      revalidateOnMount: false,
    },
  );

  // Fill the res beyond the SSR prefix by refetching the full .dat on mount.
  useEffect(() => {
    mutate();
  }, [mutate]);

  // Find current board
  const currentBoard = boards?.find(
    (board: { board_key: string }) => board.board_key === params.boardKey,
  );

  const boardName = currentBoard?.name || "";
  // Decoded refs can reconstruct markup (e.g. &#60;), so only the raw title may go to innerHTML.
  const threadNameHtml = posts?.threadName || "";
  const threadName = useMemo(() => decodeNumericCharRefs(threadNameHtml), [threadNameHtml]);

  const filterResults = useMemo(
    () => posts?.responses.map(shouldFilterResponse) ?? [],
    [posts?.responses, shouldFilterResponse],
  );

  const responsesToRender = posts?.responses ?? [];

  if (
    thread.redirected &&
    diffFromNow(lastResponseDate(posts?.responses || []) || new Date(0)) > 60 * 60 * 24 * 1
  ) {
    return (
      <div className="flex flex-col items-center justify-center h-screen">
        <p className="text-gray-600 dark:text-gray-400">
          このスレッドはしばらく前にdat落ちしたため、Webブラウザからは閲覧できません。
        </p>
        <Link to={`/${params.boardKey}`} className="mt-4 text-blue-500">
          戻る
        </Link>
      </div>
    );
  }

  return (
    <div className={twMerge("flex flex-col min-h-screen dark:bg-gray-900 dark:text-gray-100")}>
      {/* Pull-to-refresh indicator at bottom */}
      {(isPulling || isPullRefreshing) && (
        <div
          className="fixed bottom-0 left-0 right-0 z-40 flex justify-center items-center transition-all duration-200"
          style={{
            paddingBottom: isPullRefreshing ? "16px" : `${Math.min(pullDistance / 2, 40)}px`,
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

      <header className="fixed top-0 left-0 right-0 z-5 bg-white dark:bg-gray-900 shadow-md transition-transform duration-300 flex items-center p-3 lg:p-4 h-18 lg:h-16">
        <Link to={`/${params.boardKey}`}>
          <FaArrowLeft className="mr-1 lg:mx-2 lg:mr-4 w-6 h-6" />
        </Link>

        <Meta
          bbsName={eddistData?.bbsName}
          threadName={threadName}
          canonicalUrl={canonicalUrl}
          noIndex={noIndex}
        />
        {/* Mobile header - Board name above thread name */}
        <div className="grow md:hidden">
          <p className="text-xs text-gray-600 dark:text-gray-400 truncate">{boardName}</p>
          <h1
            className="text-sm line-clamp-2 font-medium break-all"
            title={threadName}
            // biome-ignore lint/security/noDangerouslySetInnerHtml: BBS thread name rendered as HTML
            dangerouslySetInnerHTML={{ __html: threadNameHtml }}
          ></h1>
        </div>

        {/* Desktop header - Board name and thread name on same line */}
        <div className="hidden md:flex items-center grow">
          <h1 className="text-2xl whitespace-nowrap" title={boardName}>
            {boardName}
          </h1>
          {threadName && (
            <>
              <span className="mx-3 ml-4">-</span>
              <p
                className="text-xl line-clamp-2 break-all"
                title={threadName}
                // biome-ignore lint/security/noDangerouslySetInnerHtml: BBS thread name rendered as HTML
                dangerouslySetInnerHTML={{ __html: threadNameHtml }}
              ></p>
            </>
          )}
        </div>
        <button
          type="button"
          onClick={handleRefresh}
          disabled={isRefreshing || isPullRefreshing}
          className="hidden lg:flex px-3 py-2 lg:px-4 lg:py-2 mx-1 text-sm lg:text-base rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-gray-700 transition-colors items-center disabled:opacity-50 disabled:cursor-not-allowed"
          title="更新"
        >
          <FaSync
            className={twMerge("w-4 h-4", (isRefreshing || isPullRefreshing) && "animate-spin")}
          />
        </button>
        <NGSettingsLauncher
          enableSafeMode={enableSafeMode}
          title="NG設定"
          className="px-3 py-2 lg:px-4 lg:py-2 mx-1 text-sm lg:text-base rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-800 text-gray-700 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-gray-700 transition-colors"
        >
          <FaCog className="w-4 h-4" />
        </NGSettingsLauncher>
        <PostResponseLauncher
          boardKey={params.boardKey ?? ""}
          threadKey={params.threadKey ?? ""}
          refetchThread={mutate}
          className={twMerge(
            "px-3 py-2 lg:px-6 lg:py-3 lg:mx-2 w-12 h-10 lg:w-35",
            params.boardKey || params.threadKey || "hidden",
          )}
        >
          <FaPen className="lg:mr-3" />
          <span className="lg:block hidden">書き込み</span>
        </PostResponseLauncher>
      </header>

      <main className="grow pt-18 lg:pt-16">
        <div className="max-w-7xl mx-auto">
          <div className="bg-white dark:bg-gray-900 border border-gray-300 dark:border-gray-700 rounded-lg shadow-md">
            {responsesToRender.map((post) => {
              const filterResult = filterResults[post.id - 1];
              const isExpanded = expandedNGPosts.has(post.id);
              const visibleRefs =
                post.refs?.filter((refId) => !filterResults[refId - 1]?.filtered) ?? [];

              // Completely hidden
              if (filterResult.filtered && filterResult.hideMode === "hidden") {
                return null;
              }

              // Collapsed with expand option
              if (filterResult.filtered && filterResult.hideMode === "collapsed" && !isExpanded) {
                return (
                  <div
                    key={post.id}
                    className="border-b border-gray-300 dark:border-gray-700 p-4 bg-gray-50 dark:bg-gray-800"
                  >
                    <div className="text-sm text-gray-400 dark:text-gray-500 flex justify-between items-center">
                      <span>
                        {post.id}.{" "}
                        {filterResult.source === "shared"
                          ? "このレスは共有NGにより非表示"
                          : "このレスはNG設定により非表示"}
                      </span>
                      <button
                        onClick={() =>
                          setExpandedNGPosts((prev) => {
                            const newSet = new Set(prev);
                            newSet.add(post.id);
                            return newSet;
                          })
                        }
                        className="text-blue-500 hover:text-blue-700 text-xs px-2 py-1 rounded hover:bg-blue-50 dark:hover:bg-blue-900 transition-colors"
                        type="button"
                      >
                        表示
                      </button>
                    </div>
                  </div>
                );
              }

              // Normal rendering (not filtered or expanded)
              return (
                <div key={post.id} className="border-b border-gray-300 dark:border-gray-700 p-4">
                  <div className="text-sm text-gray-500 dark:text-gray-400">
                    {post.id}{" "}
                    {visibleRefs.length > 0 && constructReferredNum(visibleRefs, openPopup)}.{" "}
                    {/* biome-ignore lint/a11y/noStaticElementInteractions: BBS name element with context menu for NG word filtering */}
                    <span
                      className="select-none md:select-auto"
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setContextMenuResponse(post);
                        setContextMenuType("name");
                        contextMenuHandlers.onContextMenu(e);
                      }}
                      onTouchStart={(e) => {
                        setContextMenuResponse(post);
                        setContextMenuType("name");
                        contextMenuHandlers.onTouchStart(e);
                      }}
                      onTouchMove={contextMenuHandlers.onTouchMove}
                      onTouchEnd={contextMenuHandlers.onTouchEnd}
                      onTouchCancel={contextMenuHandlers.onTouchCancel}
                    >
                      {processPostName(post.name)}
                    </span>{" "}
                    {post.date}{" "}
                    {/* biome-ignore lint/a11y/noStaticElementInteractions: clickable author ID, styled span not a button */}
                    {/* biome-ignore lint/a11y/useKeyWithClickEvents: clickable author ID, styled span not a button */}
                    <span
                      onClick={(e) =>
                        openPopup(e, posts.authorIdMap.get(post.authorId)?.map(([, i]) => i) ?? [])
                      }
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setContextMenuResponse(post);
                        setContextMenuType("authorId");
                        contextMenuHandlers.onContextMenu(e);
                      }}
                      onTouchStart={(e) => {
                        setContextMenuResponse(post);
                        setContextMenuType("authorId");
                        contextMenuHandlers.onTouchStart(e);
                      }}
                      onTouchMove={contextMenuHandlers.onTouchMove}
                      onTouchEnd={contextMenuHandlers.onTouchEnd}
                      onTouchCancel={contextMenuHandlers.onTouchCancel}
                      style={{ cursor: "pointer" }}
                      className={`select-none md:select-auto ${authorIdResponseCountToColor(
                        posts.authorIdMap.get(post.authorId)?.length ?? 0,
                      )}`}
                    >
                      ID:{post.authorId}{" "}
                      {(posts.authorIdMap.get(post.authorId)?.length ?? 0) > 1 && (
                        <span>
                          ({post.authorIdAppearBeforeCount}/
                          {posts.authorIdMap.get(post.authorId)?.length})
                        </span>
                      )}
                    </span>
                  </div>
                  <div
                    className="text-gray-800 dark:text-gray-200 mt-2 wrap-break-word"
                    data-ng-target="body"
                    data-ng-response-id={post.id}
                  >
                    {processPostBody(post.bodyParts, openPopup)}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </main>

      {popups.map((popup, idx) => {
        const isTop = idx === popups.length - 1;
        const isMobile = window.innerWidth < MOBILE_BREAKPOINT;

        return (
          <div
            key={popup.id}
            ref={popup.ref}
            style={{
              top: isMobile ? popup.y + 48 : popup.y,
              left: popup.x,
              maxHeight: isMobile
                ? MAX_POPUP_HEIGHT_MOBILE
                : Math.min(window.innerHeight * 0.9, window.innerHeight - popup.y - 20),
              zIndex: 1 + idx,
            }}
            className={twMerge(
              "bg-white dark:bg-gray-800 border border-gray-300 dark:border-gray-600 rounded-lg shadow-md p-2 fixed whitespace-normal",
              isMobile
                ? `max-w-[${MAX_POPUP_WIDTH_MOBILE}px] w-[${MAX_POPUP_WIDTH_MOBILE}px]`
                : `max-w-[${MAX_POPUP_WIDTH_DESKTOP}px] w-auto`,
              isTop
                ? "overflow-y-auto pointer-events-auto"
                : "overflow-y-hidden pointer-events-none",
            )}
          >
            {popup.posts.map((p) => (
              <div
                key={p.id}
                className="border-b border-gray-200 dark:border-gray-600 mb-2 pb-2 last:border-none last:mb-0 last:pb-0"
              >
                <div className="text-sm text-gray-500 dark:text-gray-400">
                  {p.id}. {p.name} {p.date}{" "}
                  {/* biome-ignore lint/a11y/noStaticElementInteractions: clickable author ID, styled span not a button */}
                  {/* biome-ignore lint/a11y/useKeyWithClickEvents: clickable author ID, styled span not a button */}
                  <span
                    onClick={(e) =>
                      openPopup(e, posts.authorIdMap.get(p.authorId)?.map(([, i]) => i) ?? [])
                    }
                    style={{ cursor: "pointer" }}
                    className={authorIdResponseCountToColor(
                      posts.authorIdMap.get(p.authorId)?.length ?? 0,
                    )}
                  >
                    ID:{p.authorId}{" "}
                    {(posts.authorIdMap.get(p.authorId)?.length ?? 0) > 1 && (
                      <span>
                        ({p.authorIdAppearBeforeCount}/{posts.authorIdMap.get(p.authorId)?.length})
                      </span>
                    )}
                  </span>
                </div>
                <div className="text-gray-800 dark:text-gray-200 mt-1 wrap-break-word">
                  {processPostBody(p.bodyParts, openPopup)}
                </div>
              </div>
            ))}
          </div>
        );
      })}

      {menuState.isOpen && contextMenuResponse && contextMenuType && (
        <NGContextMenu
          x={menuState.x}
          y={menuState.y}
          boardKey={params.boardKey ?? ""}
          onClose={closeMenu}
          actions={
            enableAuthorIdSearch &&
            params.boardKey &&
            contextMenuType === "authorId" &&
            isTodayAuthorId(contextMenuResponse.authorId, contextMenuResponse.date)
              ? [
                  {
                    href: authorIdSearchPath(params.boardKey, {
                      date: todayJst(),
                      id: contextMenuResponse.authorId,
                    }),
                    label: "この ID の今日の投稿",
                  },
                ]
              : []
          }
          options={(() => {
            if (contextMenuType === "authorId") {
              return [
                {
                  label: "投稿者ID",
                  value: contextMenuResponse.authorId,
                  category: "response.authorIds" as const,
                  isResponse: true,
                },
              ];
            } else if (contextMenuType === "name") {
              return [
                {
                  label: "投稿者名",
                  value: contextMenuResponse.name,
                  category: "response.names" as const,
                  isResponse: true,
                },
              ];
            }
            return [];
          })()}
        />
      )}

      <FloatingNGButton />
    </div>
  );
};

const processPostName = (name: string) => {
  // </b>(Lv1 xxxx-xxxx)<b> to <b>Lv1 xxxx-xxxx</b>
  const regex = /<\/b>(.*?)<b>/g;
  const parts = name.split(regex);
  const processedParts = parts.map((part, index) => {
    if (index % 2 === 0) {
      return part;
    } else {
      return (
        // biome-ignore lint/suspicious/noArrayIndexKey: text segments from regex split have no stable IDs
        <span key={index} className="text-cyan-700 dark:text-cyan-400">
          {part}
        </span>
      );
    }
  });
  return processedParts;
};

const authorIdResponseCountToColor = (authorIdResponseCount: number): string => {
  if (authorIdResponseCount <= 1) {
    return "";
  } else if (authorIdResponseCount <= 5) {
    return "text-blue-500";
  } else {
    return "text-red-500";
  }
};

const constructReferredNum = (
  refs: number[],
  popup: (e: React.MouseEvent, indices: number[]) => void,
) => (
  // biome-ignore lint/a11y/noStaticElementInteractions: clickable ref count, styled span not a button
  // biome-ignore lint/a11y/useKeyWithClickEvents: clickable ref count, styled span not a button
  <span
    onClick={(e) =>
      popup(
        e,
        refs.map((x) => x - 1),
      )
    }
    className="text-blue-400 hover:text-blue-600 cursor-pointer"
  >
    (+{refs.length})
  </span>
);

const processPostBody = (
  bodyParts: BodyAnchorPart[],
  popup: (e: React.MouseEvent, indices: number[]) => void,
) => (
  <span>
    {bodyParts.map((part, i) =>
      part.isMatch ? (
        // biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: body parts from parsed BBS post have no stable IDs
        <span
          // biome-ignore lint/suspicious/noArrayIndexKey: body parts from parsed BBS post have no stable IDs
          key={i}
          className="text-blue-400 hover:text-blue-600 cursor-pointer"
          onClick={(e) => popup(e, [parseInt(part.text.slice(2), 10) - 1])}
        >
          {part.text}
        </span>
      ) : (
        // biome-ignore lint/suspicious/noArrayIndexKey lint/security/noDangerouslySetInnerHtml: body parts from parsed BBS post have no stable IDs
        <span key={i} dangerouslySetInnerHTML={{ __html: part.text }}></span>
      ),
    )}
  </span>
);

export default ThreadPage;
