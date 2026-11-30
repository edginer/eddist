import { Link } from "react-router";
import { type Board, fetchBoards } from "~/api-client/board";
import { fetchClientConfig } from "~/api-client/client-config";
import { fetchLatestNotices, type NoticeListItem } from "~/api-client/notice";
import { Footer } from "~/components/Footer";
import { PageMetadata } from "~/components/PageMetadata";
import { getCanonicalUrl } from "~/utils/metadata";
import type { Route } from "./+types/TopPage";

export const headers = () => ({
  "Cache-Control": "s-maxage=300",
});

export const loader = async ({ context, request }: Route.LoaderArgs) => {
  const baseUrl = context.EDDIST_SERVER_URL ?? import.meta.env.VITE_EDDIST_SERVER_URL;

  const clientConfig = await fetchClientConfig({ baseUrl }).catch(() => ({
    enable_user_registration: false,
  }));

  return {
    eddistData: {
      bbsName: context.BBS_NAME ?? "エッヂ掲示板",
      availableUserRegistration: clientConfig.enable_user_registration,
    },
    canonicalUrl: getCanonicalUrl(context.PUBLIC_BASE_URL, request, "/"),
    boards: await fetchBoards({ baseUrl }),
    notices: await fetchLatestNotices({ baseUrl }).catch(() => []),
  };
};

function TopPage({
  loaderData: { eddistData, canonicalUrl, boards, notices },
}: Route.ComponentProps) {
  return (
    <div className="min-h-[calc(100vh-1rem)] lg:min-h-[calc(100vh-4rem)] flex flex-col dark:text-gray-100">
      <PageMetadata
        title={eddistData.bbsName}
        siteName={eddistData.bbsName}
        canonicalUrl={canonicalUrl}
      />
      <article className="flex-1">
        <header className="flex items-center gap-3">
          <img
            src="/eddist-logo-transparent.png"
            alt=""
            aria-hidden="true"
            className="size-10 shrink-0 object-contain lg:size-14"
          />
          <h1 className="text-3xl lg:text-5xl">{eddistData?.bbsName}</h1>
        </header>
        <section className="py-4 pt-8">
          <h2 className="text-2xl lg:text-4xl">板一覧</h2>
          <ul className="text-left list-disc list-inside pl-4 py-2 lg:text-lg">
            {boards.map((board: Board) => (
              <li key={board.board_key}>
                <Link to={`/${board.board_key}`} className="text-blue-500">
                  {board.name}
                </Link>
              </li>
            ))}
          </ul>
        </section>
        <section className="py-4 pt-8">
          <h2 className="text-2xl lg:text-4xl">認証ページ</h2>
          <p className="text-left py-2 lg:text-lg">認証ページへのリンクはこちら</p>
          <a href="/auth-code" className="text-blue-500 text-left py-2 lg:text-lg">
            認証ページ
          </a>
        </section>
        {eddistData?.availableUserRegistration && (
          <section>
            <h2 className="text-2xl lg:text-4xl">ユーザーページ・ログイン</h2>
            <a href="/user" className="text-blue-500 text-left py-2 pt-4 lg:text-lg">
              ユーザーページ
            </a>
            <p className="text-left py-2 lg:text-lg">
              書き込み認証済みのブラウザでログインすると、ユーザー登録されます。
            </p>
          </section>
        )}
        <section className="py-4 pt-4">
          <h2 className="text-2xl lg:text-4xl">利用規約</h2>
          <p className="text-left py-2 lg:text-lg">
            <Link to="/terms" className="text-blue-500">
              利用規約・問い合わせ先はこちら
            </Link>
          </p>
        </section>
        {notices && notices.length > 0 && (
          <section className="py-4 pt-8">
            <h2 className="text-2xl lg:text-4xl">お知らせ</h2>
            <ul className="text-left list-disc list-inside pl-4 py-2 lg:text-lg">
              {notices.map((notice: NoticeListItem) => (
                <li key={notice.slug}>
                  <span className="text-gray-500 dark:text-gray-400 mr-2">
                    {new Date(notice.published_at).toLocaleDateString("ja-JP", {
                      year: "numeric",
                      month: "2-digit",
                      day: "2-digit",
                    })}
                  </span>
                  <Link to={`/notices/${notice.slug}`} className="text-blue-500">
                    {notice.title}
                  </Link>
                </li>
              ))}
            </ul>
            <Link to="/notices" className="text-blue-500 text-sm">
              もっと見る
            </Link>
          </section>
        )}
      </article>
      <Footer />
    </div>
  );
}

export default TopPage;
