import { data, Form, Link, redirect, useNavigation } from "react-router";
import { PageMetadata } from "~/components/PageMetadata";
import {
  authorIdSearchPath,
  decodeThreadTitle,
  fromPathAuthorId,
  todayJst,
} from "~/utils/authorIdSearch";
import { parseCookie } from "~/utils/cookie";
import { getCanonicalUrl } from "~/utils/metadata";
import type { Route } from "./+types/AuthorIdSearchPage";

interface LookupPage {
  date: string;
  oldest_date: string;
  board_name: string;
  posts: ({ posted_at: string; thread_number: number; title: string } | null)[];
  next_page: number | null;
}

export const headers = ({ loaderHeaders }: Route.HeadersArgs) => {
  const result = new Headers({
    "Cache-Control": "private, no-store",
    "Referrer-Policy": "no-referrer",
  });
  const retryAfter = loaderHeaders.get("Retry-After");
  if (retryAfter) result.set("Retry-After", retryAfter);
  return result;
};

export const loader = async ({ context, params, request }: Route.LoaderArgs) => {
  const boardKey = params.boardKey;
  if (!boardKey || !/^[a-z0-9_-]{1,63}$/.test(boardKey)) {
    throw new Response("Not Found", { status: 404 });
  }

  const requestUrl = new URL(request.url);
  // The search form submits a query string; every search result lives at exactly one path.
  const queryId = requestUrl.searchParams.get("id");
  if (queryId) {
    throw redirect(
      authorIdSearchPath(boardKey, {
        date: requestUrl.searchParams.get("date") || todayJst(),
        id: queryId,
      }),
    );
  }

  if (Boolean(params.date) !== Boolean(params.authorId)) {
    throw new Response("Not Found", { status: 404 });
  }

  const canonicalUrl = getCanonicalUrl(
    context.PUBLIC_BASE_URL,
    request,
    authorIdSearchPath(boardKey),
  );
  const bbsName = context.BBS_NAME ?? "エッヂ掲示板";
  const id = params.authorId ? fromPathAuthorId(params.authorId) : null;
  const page = { boardKey, id, canonicalUrl, bbsName, result: null as LookupPage | null };

  const sid = parseCookie(request.headers.get("Cookie") ?? "", "user-sid");
  const baseUrl = context.EDDIST_SERVER_URL ?? import.meta.env.VITE_EDDIST_SERVER_URL;
  const apiPath = [boardKey, "author-id-search", params.date, params.authorId, params.page]
    .filter((segment) => segment !== undefined)
    .map((segment) => encodeURIComponent(segment))
    .join("/");
  const url = new URL(`/api/${apiPath}`, baseUrl || requestUrl.origin);
  try {
    const response = await fetch(url, {
      headers: sid ? { Cookie: `user-sid=${sid}` } : undefined,
      redirect: "error",
      cache: "no-store",
      signal: request.signal,
    });

    const status = response.status;
    const result: LookupPage | null = response.ok ? await response.json() : null;
    const retryAfter = response.headers.get("Retry-After");

    return data(
      { ...page, status, result },
      {
        status,
        headers: retryAfter ? { "Retry-After": retryAfter } : undefined,
      },
    );
  } catch {
    return data({ ...page, status: 503 }, { status: 503 });
  }
};

const postTime = new Intl.DateTimeFormat("ja-JP", {
  timeZone: "Asia/Tokyo",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
});

const failureMessages: Record<number, string> = {
  400: "投稿 ID と日付を確認して、もう一度検索してください。",
  403: "このアカウントでは投稿 ID 検索を利用できません。",
  404: "投稿 ID 検索ページが見つかりませんでした。",
  429: "検索が集中しています。少し待ってからやり直してください。",
};

export default function AuthorIdSearchPage({ loaderData }: Route.ComponentProps) {
  const { boardKey, id, result, status, bbsName, canonicalUrl } = loaderData;
  const navigation = useNavigation();
  const pending = navigation.state !== "idle";

  const posts = result?.posts.filter((post) => post !== null) ?? [];
  const today = todayJst();
  const selectableDates = result && result.oldest_date < today;

  return (
    <main className="mx-auto max-w-3xl space-y-6 dark:text-gray-100">
      <PageMetadata
        title={`投稿 ID 検索 - ${bbsName}`}
        siteName={bbsName}
        canonicalUrl={canonicalUrl}
        noIndex
      />
      <header className="space-y-2">
        <Link to={`/${boardKey}`} className="text-sm text-blue-600 dark:text-blue-400">
          ← {result?.board_name ?? "板"}に戻る
        </Link>
        <h1 className="text-2xl font-semibold">投稿 ID 検索</h1>
        {result && <p className="text-sm text-gray-600 dark:text-gray-400">{result.date}（JST）</p>}
      </header>

      {status === 401 ? (
        <section className="space-y-3">
          <p>投稿 ID 検索には登録アカウントでのログインが必要です。</p>
          <a href="/user/login" className="text-blue-600 underline dark:text-blue-400">
            ログイン
          </a>
        </section>
      ) : (
        <>
          {(result || status === 400 || status === 429) && (
            <Form method="get" action={authorIdSearchPath(boardKey)} className="space-y-2">
              <label htmlFor="author-id-search-input" className="block text-sm font-medium">
                投稿 ID
              </label>
              <div className="flex flex-wrap gap-2">
                <input
                  id="author-id-search-input"
                  key={id}
                  name="id"
                  type="search"
                  defaultValue={id ?? ""}
                  maxLength={9}
                  autoComplete="off"
                  spellCheck={false}
                  required
                  className="min-w-0 flex-1 rounded-md border border-gray-300 bg-white px-3 py-2 font-mono dark:border-gray-600 dark:bg-gray-800"
                />
                {selectableDates && (
                  <input
                    key={result.date}
                    name="date"
                    type="date"
                    aria-label="日付（JST）"
                    defaultValue={result.date}
                    min={result.oldest_date}
                    max={today}
                    required
                    className="rounded-md border border-gray-300 bg-white px-3 py-2 dark:border-gray-600 dark:bg-gray-800"
                  />
                )}
                <button
                  type="submit"
                  disabled={pending}
                  className="rounded-md bg-blue-600 px-4 py-2 text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  検索
                </button>
              </div>
            </Form>
          )}

          {!result && (
            <p role="status">
              {failureMessages[status] ?? "現在検索できません。時間をおいてやり直してください。"}
            </p>
          )}

          {result && id && (
            <section aria-label="検索結果" aria-busy={pending}>
              {posts.length ? (
                <ul className="divide-y divide-gray-200 dark:divide-gray-700">
                  {posts.map((post, index) => (
                    <li
                      // biome-ignore lint/suspicious/noArrayIndexKey: distinct public posts may share a timestamp and thread
                      key={`${post.posted_at}-${post.thread_number}-${index}`}
                      className="flex items-baseline gap-3 py-3"
                    >
                      <time
                        dateTime={post.posted_at}
                        className="shrink-0 font-mono text-sm tabular-nums"
                      >
                        {postTime.format(new Date(post.posted_at))}
                      </time>
                      <Link
                        to={`/${boardKey}/${post.thread_number}`}
                        className="break-all text-blue-700 hover:underline dark:text-blue-400"
                      >
                        {decodeThreadTitle(post.title) || `スレッド ${post.thread_number}`}
                      </Link>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="text-sm text-gray-600 dark:text-gray-400">
                  {result.posts.length
                    ? "このページに表示できる投稿はありません。"
                    : "該当する投稿はありません。"}
                </p>
              )}

              {result.next_page !== null && (
                <Link
                  to={authorIdSearchPath(boardKey, {
                    date: result.date,
                    id,
                    page: result.next_page,
                  })}
                  className="mt-4 inline-block text-blue-600 underline dark:text-blue-400"
                >
                  次のページ
                </Link>
              )}
            </section>
          )}
        </>
      )}
    </main>
  );
}
