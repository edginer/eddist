import { decodeNumericCharRef, numericCharRefPattern } from "./charRefs";

// IDs may contain "/", which proxies can decode out of a path segment; "_" is outside the ID alphabet.
export const toPathAuthorId = (id: string) => id.replaceAll("/", "_");
export const fromPathAuthorId = (id: string) => id.replaceAll("_", "/");

export const authorIdSearchPath = (
  boardKey: string,
  search?: { date: string; id: string; page?: number },
) => {
  const path = `/${boardKey}/author-id-search`;
  if (!search) return path;
  const segments = [search.date, toPathAuthorId(search.id)];
  if (search.page && search.page > 1) segments.push(String(search.page));
  return `${path}/${segments.map(encodeURIComponent).join("/")}`;
};

export const todayJst = () => new Date(Date.now() + 9 * 60 * 60 * 1000).toISOString().slice(0, 10);

export const isTodayAuthorId = (id: string, datDate: string) =>
  /^[A-Za-z0-9./]{9}$/.test(id) && datDate.startsWith(`${todayJst().replaceAll("-", "/")}(`);

const titleEntities: Record<string, string> = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
};

// One pass, so "&amp;#60;" stays as the text "&#60;".
const titleEntityPattern = new RegExp(`&(?:amp|lt|gt|quot|#39);|${numericCharRefPattern}`, "g");

export const decodeThreadTitle = (title: string) =>
  title.replace(
    titleEntityPattern,
    (entity, hexDigits?: string, decDigits?: string) =>
      titleEntities[entity] ?? decodeNumericCharRef(entity, hexDigits, decDigits),
  );
