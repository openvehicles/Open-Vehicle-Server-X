// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { apiUrl } from "../../lib/base";
import type { ThreadTab } from "../../router";
import { takeSsr } from "../../lib/ssr";
import { ApiError, rest, type FetchLike, type Json, type Row } from "../../rpc";

// The forum operations of the v2 contract (docs/api/http-v2.openapi.yaml,
// operations tagged `forum` and `discuss`, plus `files.create`), SPEC
// 26.12: page-based lists (`page`, `total`), `author_avatar` and
// `edited_by` on every post, and `forum.read.mark_all`. Every type here
// mirrors one schema of that file; every call goes through `rest`, which
// carries the session cookie and turns problem+json into `ApiError`.
// `files.create` is multipart and not under /api/v2, so it uses `fetch`
// directly.

export type CategoryRef =
  {
  id: number;
  slug: string;
  title: string;
  };

// AttachmentRef.
export type Attachment =
  {
  id: number;
  name: string;
  kind: string;
  contentType: string;
  size: number;
  url: string;
  };

// ForumCategory.
export type Category =
  {
  id: number;
  parentId: number | null;
  slug: string;
  title: string;
  description: string;
  descriptionHtml: string;
  position: number;
  readOnly: boolean;
  threadCount: number;
  postCount: number;
  latest: { threadId: number; threadSlug: string; title: string; authorName: string; at: string } | null;
  following: boolean | null;
  // forum.categories.list (SPEC 26.14): present only when `following`
  // is true — the visible threads created in the category after the
  // caller's `seen_at`, capped at 99 (the page shows 99 as "99+").
  newThreadCount: number | null;
  };

// ForumThread.
export type Thread =
  {
  id: number;
  slug: string;
  title: string;
  category: CategoryRef;
  authorName: string;
  author: string | null;
  createdAt: string;
  lastPostAt: string;
  postCount: number;
  pinned: boolean;
  locked: boolean;
  hidden: boolean;
  unread: number | null;
  following: boolean | null;
  // forum.threads.list, view=following only (SPEC 26.14): the first post
  // after the reader's position, so a row can link to it; null when
  // `unread` is not above 0 or in the other views.
  firstUnreadPostId: number | null;
  };

// DiscussPost. `body`, the Markdown source, is present only for the
// author of the post and for moderators and admins; the editor needs it.
// `author_avatar` is the local avatar URL, `<ui_path>avatar/{user_id}`
// (SPEC 26.12 Avatar, section 30 D15), absent for an author without an
// account, without an email, or when `[forum] gravatar` is off. It is
// never a gravatar.com URL and never an email hash.
// `edited_by` is the editor's current username, null when there is no
// edit or an imported edit's editor is unknown.
export type Post =
  {
  id: number;
  threadId: number;
  threadSlug: string | null;
  kind: string;
  authorName: string;
  author: string | null;
  authorAvatar: string | null;
  html: string | null;
  body?: string;
  createdAt: string;
  editedAt: string | null;
  editedBy: string | null;
  editedByOther: boolean;
  hidden: boolean;
  attachments: Attachment[];
  // Stage 6 (SPEC 26.14), all optional: the tombstone members, the role
  // of the last editor, the revision count for a caller who may list
  // the revisions, and what the caller may do with this post now. The
  // pages read `can` and never derive the rights themselves.
  // `can.delete_thread` (SPEC 26.14): true when deleting this post
  // would delete the whole thread or ticket; the confirm text uses it.
  deleted?: boolean;
  deletedAt?: string | null;
  deletedByRole?: string | null;
  editedByRole?: string | null;
  revisionCount?: number;
  can?: { edit: boolean; delete: boolean; deleteThread: boolean };
  };

// A page of a list (SPEC 26.12 "Page control"): `total` is the count of
// everything that matches the filters, not of the page.
export type PageOf<Item> =
  {
  items: Item[];
  page: number;
  pageSize: number;
  total: number;
  };

export type PostList = PageOf<Post>;

// ForumThreadView: the thread, one page of posts, and what the caller
// may do now (`can` is the only source of the moderator and reply rights).
// `replyBlocked` is SPEC 26.12 "Reply reason": null when the caller can
// reply, else `sign_in`, `email_not_verified`, `account_disabled`,
// `muted`, `locked` or `read_only`; `mutedUntil` carries the mute's end.
export type ThreadView =
  {
  thread: Thread;
  posts: PostList;
  canReply: boolean;
  replyBlocked: string | null;
  mutedUntil: string | null;
  canModerate: boolean;
  lastReadPostId: number | null;
  firstUnreadPostId: number | null;
  };

// ForumSearchResult.
export type SearchHit =
  {
  threadId: number;
  threadSlug: string;
  title: string;
  category: CategoryRef;
  postId: number;
  authorName: string;
  author: string | null;
  createdAt: string;
  snippet: string;
  };

export type SearchList = PageOf<SearchHit>;

// FileUploaded, the answer of files.create.
export type Upload =
  {
  id: number;
  markdown: string;
  };

export type ThreadSort = "latest" | "new";

// The `view` of forum.threads.list (SPEC 26.12 "Views"). `unread` needs
// a sign-in: an anonymous caller gets 401.
export type ThreadViewKind = "latest" | "unanswered" | "unread" | "following";

// The tab of the lists → the query pair the contract takes: `sort=new`
// is the New topics tab, `view=` the rest.
export function tabQuery(tab: ThreadTab): { view?: ThreadViewKind; sort?: ThreadSort }
  {
  if (tab === "new")
    {
    return { sort: "new" };
    }
  if (tab === "unanswered")
    {
    return { view: "unanswered" };
    }
  if (tab === "unread")
    {
    return { view: "unread" };
    }
  return {};
  }

// An answer body reads as a row; anything but an object reads as empty.
function rowOf(body: Json): Row
  {
  return body && typeof body === "object" && !Array.isArray(body) ? body : {};
  }

// A JSON number reads as itself; anything else as null.
function numberOf(value: Json | undefined): number | null
  {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
  }

// A JSON string reads as itself; anything else as "".
function stringOf(value: Json | undefined): string
  {
  return typeof value === "string" ? value : "";
  }

// A JSON string reads as itself; anything else as null.
function optionalString(value: Json | undefined): string | null
  {
  return typeof value === "string" ? value : null;
  }

// Reads the {id, slug, title} reference a thread or search row carries.
function categoryRefOf(item: Row): CategoryRef
  {
  const category = rowOf(item.category);
  return {
    id: numberOf(category.id) ?? 0,
    slug: stringOf(category.slug),
    title: stringOf(category.title),
    };
  }

// Reads a ForumCategory row (snake_case on the wire) into the page's Category.
function categoryOf(item: Row): Category
  {
  const latest = rowOf(item.latest);
  return {
    id: numberOf(item.id) ?? 0,
    parentId: numberOf(item.parent_id),
    slug: stringOf(item.slug),
    title: stringOf(item.title),
    description: stringOf(item.description),
    descriptionHtml: stringOf(item.description_html),
    position: numberOf(item.position) ?? 0,
    readOnly: item.read_only === true,
    threadCount: numberOf(item.thread_count) ?? 0,
    postCount: numberOf(item.post_count) ?? 0,
    latest: typeof item.latest === "object" && item.latest !== null && !Array.isArray(item.latest)
      ? {
        threadId: numberOf(latest.thread_id) ?? 0,
        threadSlug: stringOf(latest.thread_slug),
        title: stringOf(latest.title),
        authorName: stringOf(latest.author_name),
        at: stringOf(latest.at),
        }
      : null,
    following: typeof item.following === "boolean" ? item.following : null,
    newThreadCount: numberOf(item.new_thread_count),
    };
  }

// Reads a ForumThread row; a row without a numeric `id` reads as null.
function threadOf(item: Row): Thread | null
  {
  if (typeof item.id !== "number")
    {
    return null;
    }
  return {
    id: item.id,
    slug: stringOf(item.slug),
    title: stringOf(item.title),
    category: categoryRefOf(item),
    authorName: stringOf(item.author_name),
    author: optionalString(item.author),
    createdAt: stringOf(item.created_at),
    lastPostAt: stringOf(item.last_post_at),
    postCount: numberOf(item.post_count) ?? 0,
    pinned: item.pinned === true,
    locked: item.locked === true,
    hidden: item.hidden === true,
    unread: numberOf(item.unread),
    following: typeof item.following === "boolean" ? item.following : null,
    firstUnreadPostId: numberOf(item.first_unread_post_id),
    };
  }

// Reads one attachment row into the page's Attachment.
function attachmentOf(item: Row): Attachment
  {
  return {
    id: numberOf(item.id) ?? 0,
    name: stringOf(item.name),
    kind: stringOf(item.kind),
    contentType: stringOf(item.content_type),
    size: numberOf(item.size) ?? 0,
    url: stringOf(item.url),
    };
  }

// Reads a DiscussPost row; a row without a numeric `id` reads as null.
function postOf(item: Row): Post | null
  {
  if (typeof item.id !== "number")
    {
    return null;
    }
  return {
    id: item.id,
    threadId: numberOf(item.thread_id) ?? 0,
    threadSlug: optionalString(item.thread_slug),
    kind: stringOf(item.kind),
    authorName: stringOf(item.author_name),
    author: optionalString(item.author),
    authorAvatar: optionalString(item.author_avatar),
    html: optionalString(item.html),
    body: typeof item.body === "string" ? item.body : undefined,
    createdAt: stringOf(item.created_at),
    editedAt: optionalString(item.edited_at),
    editedBy: optionalString(item.edited_by),
    editedByOther: item.edited_by_other === true,
    hidden: item.hidden === true,
    attachments: Array.isArray(item.attachments)
      ? item.attachments.filter((entry): entry is Row => Boolean(entry) && typeof entry === "object" && !Array.isArray(entry)).map(attachmentOf)
      : [],
    deleted: item.deleted === true,
    deletedAt: optionalString(item.deleted_at),
    deletedByRole: optionalString(item.deleted_by_role),
    editedByRole: optionalString(item.edited_by_role),
    revisionCount: numberOf(item.revision_count) ?? undefined,
    can: postCanOf(item.can),
    };
  }

// The page members of a list answer (SPEC 26.12): `page` 1-based,
// `page_size` the contract's page size, `total` the count of everything
// that matched. A server that predates 26.12 (no `page`) reads as page 1.
function pageOf<Item>(row: Row, mapItem: (item: Row) => Item | null): PageOf<Item>
  {
  const items = Array.isArray(row.items)
    ? row.items.filter((item): item is Row => Boolean(item) && typeof item === "object" && !Array.isArray(item))
      .map(mapItem).filter((item): item is Item => item !== null)
    : [];
  return {
    items,
    page: numberOf(row.page) ?? 1,
    pageSize: numberOf(row.page_size) ?? 0,
    total: numberOf(row.total) ?? items.length,
    };
  }

// The three reads the server may have rendered into the page (SPEC
// 26.14 "Embedded data", "Start of the SPA"): an anonymous visitor takes
// the embedded answer instead of fetching it. A signed-in visitor always
// fetches — `takeSsr` refuses while the session is signed in — so the
// per-user `following`, `unread` and `can` come from the credential.
// The answer also carries the optional top-level `notice` (SPEC 26.14,
// `[forum] notice`), which every forum page shows as one muted line.
export type CategoryList =
  {
  categories: Category[];
  notice: string | null;
  };

export async function listCategoriesPage(): Promise<CategoryList>
  {
  const ssr = takeSsr("forum.categories.list", {});
  const row = rowOf(ssr ?? await rest("GET", "/api/v2/forum/categories"));
  return {
    categories: Array.isArray(row.items)
      ? row.items.filter((item): item is Row => Boolean(item) && typeof item === "object" && !Array.isArray(item))
        .map(categoryOf)
      : [],
    notice: optionalString(row.notice),
    };
  }

// forum.categories.list: the category tree only, without the optional
// `notice` line.
export async function listCategories(): Promise<Category[]>
  {
  return (await listCategoriesPage()).categories;
  }

// forum.following.count (SPEC 26.6, 26.14): the two counts behind the
// header's Following badge — followed threads with unread posts, and
// followed categories with new threads. Signed in only; the header
// shows the sum.
export type ForumFollowingCount =
  {
  threads: number;
  categories: number;
  };

export async function followingCount(): Promise<ForumFollowingCount>
  {
  const row = rowOf(await rest("GET", "/api/v2/forum/following/count"));
  return { threads: numberOf(row.threads) ?? 0, categories: numberOf(row.categories) ?? 0 };
  }

// The forum admin operations (SPEC §26.12 "Forum admin"): create, update,
// delete and reorder categories. All admin only; a 403 `forbidden` comes
// back for anyone else, a 409 `slug_taken` for a duplicate slug, a 400
// `validation` for a move past depth 4 or under a descendant, and a 409
// `not_empty` for deleting a category with threads or children.

export type CategoryPatch =
  {
  title?: string;
  slug?: string;
  description?: string;
  parent_id?: number | null;
  read_only?: boolean;
  position?: number;
  };

// forum.admin.categories.create (SPEC 26.12 "Forum admin"): a new
// top-level or child category.
export async function createCategory(body: { title: string; slug?: string; description?: string; parent_id?: number | null; read_only?: boolean }): Promise<Category>
  {
  return categoryOf(rowOf(await rest("POST", "/api/v2/forum/admin/categories", body as unknown as Json)));
  }

// forum.admin.category.update: a partial change of one category.
export async function updateCategory(id: number, patch: CategoryPatch): Promise<Category>
  {
  return categoryOf(rowOf(await rest("PATCH", `/api/v2/forum/admin/categories/${id}`, patch as unknown as Json)));
  }

// forum.admin.category.delete: refuses with 409 `not_empty` while the
// category still has threads or children.
export async function deleteCategory(id: number): Promise<void>
  {
  await rest("DELETE", `/api/v2/forum/admin/categories/${id}`);
  }

// `ids` is exactly the current children of `parent_id`; the server sets
// `position` 0..n-1 in that order.
export async function reorderCategories(parentId: number | null, ids: number[]): Promise<void>
  {
  await rest("POST", "/api/v2/forum/admin/categories/reorder", { parent_id: parentId, ids });
  }

export type ThreadQuery =
  {
  category?: string;
  view?: ThreadViewKind;
  sort?: ThreadSort;
  page?: number;
  };

export type ThreadList = PageOf<Thread>;

// forum.threads.list: one page of a list, filtered by category, `view`
// and `sort`, omitting the params whose value is the default.
export async function listThreads(query: ThreadQuery): Promise<ThreadList>
  {
  const params = new URLSearchParams();
  if (query.category !== undefined && query.category !== "")
    {
    params.set("category", query.category);
    }
  if (query.view !== undefined && query.view !== "latest")
    {
    params.set("view", query.view);
    }
  if (query.sort !== undefined && query.sort !== "latest")
    {
    params.set("sort", query.sort);
    }
  if (query.page !== undefined && query.page > 1)
    {
    params.set("page", String(query.page));
    }
  const suffix = params.toString();
  // The block's params are exactly what this call puts on the wire
  // (SPEC 26.14).
  const wire: Row = {};
  params.forEach((value, key) =>
    {
    wire[key] = value;
    });
  const ssr = takeSsr("forum.threads.list", wire);
  const row = rowOf(ssr ?? await rest("GET", `/api/v2/forum/threads${suffix === "" ? "" : `?${suffix}`}`));
  return pageOf(row, threadOf);
  }

// `page` and `post` are exclusive on the wire (SPEC 26.12): both is a
// 400 the caller never builds.
export async function getThread(id: number, query: { page?: number; post?: number } = {}): Promise<ThreadView>
  {
  const params = new URLSearchParams();
  if (query.page !== undefined && query.page > 1)
    {
    params.set("page", String(query.page));
    }
  if (query.post !== undefined)
    {
    params.set("post", String(query.post));
    }
  const suffix = params.toString();
  // The block's params carry the path's thread id and the query (SPEC
  // 26.14); `thread_id` keeps the answer of another thread from
  // matching on a page that names two threads.
  const wire: Row = { thread_id: id };
  params.forEach((value, key) =>
    {
    wire[key] = value;
    });
  const ssr = takeSsr("forum.thread.get", wire);
  const row = rowOf(ssr ?? await rest("GET", `/api/v2/forum/threads/${id}${suffix === "" ? "" : `?${suffix}`}`));
  const thread = threadOf(rowOf(row.thread));
  if (thread === null)
    {
    throw new Error("The server did not return the thread.");
    }
  const can = rowOf(row.can);
  const posts = pageOf(rowOf(row.posts), postOf);
  return {
    thread,
    posts,
    canReply: can.reply === true,
    replyBlocked: typeof can.reply_blocked === "string" ? can.reply_blocked : null,
    mutedUntil: typeof can.muted_until === "string" ? can.muted_until : null,
    canModerate: can.moderate === true,
    lastReadPostId: numberOf(row.last_read_post_id),
    firstUnreadPostId: numberOf(row.first_unread_post_id),
    };
  }

// forum.post.get: one post by id.
export async function getPost(postId: number): Promise<Post>
  {
  const row = rowOf(await rest("GET", `/api/v2/forum/posts/${postId}`));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the post.");
    }
  return post;
  }

// forum.threads.create: a new thread in a category, with optional
// uploaded attachments.
export async function createThread(body: { category: string; title: string; body: string; attachments?: number[] }): Promise<Thread>
  {
  const payload: Row = { category: body.category, title: body.title, body: body.body };
  if (body.attachments !== undefined && body.attachments.length > 0)
    {
    payload.attachments = body.attachments;
    }
  const row = rowOf(await rest("POST", "/api/v2/forum/threads", payload));
  const thread = threadOf(row);
  if (thread === null)
    {
    throw new Error("The server did not return the new thread.");
    }
  return thread;
  }

// forum.posts.create: a reply to a thread, with optional attachments.
export async function createPost(threadId: number, body: { body: string; attachments?: number[] }): Promise<Post>
  {
  const payload: Row = { body: body.body };
  if (body.attachments !== undefined && body.attachments.length > 0)
    {
    payload.attachments = body.attachments;
    }
  const row = rowOf(await rest("POST", `/api/v2/forum/threads/${threadId}/posts`, payload));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the new post.");
    }
  return post;
  }

// discuss.preview: the server's Markdown pipeline, for the editor's
// Preview tab. Signed in only.
export async function preview(body: string): Promise<string>
  {
  const row = rowOf(await rest("POST", "/api/v2/discuss/preview", { body }));
  return stringOf(row.html);
  }

// forum.read.mark: moves the caller's read marker in a thread to a post.
export async function markRead(threadId: number, lastPostId: number): Promise<void>
  {
  await rest("POST", `/api/v2/forum/threads/${threadId}/read`, { last_post_id: lastPostId });
  }

// forum.read.mark_all (SPEC 26.12 "Unread and Mark all read"): without a
// category the caller's `read_all_post_id` moves to the newest post of
// the whole forum; with one, every thread of that category and its
// descendants is marked read up to its last post. 204, never moves a
// marker back.
export async function markAllRead(category?: string): Promise<void>
  {
  const body: Row = category === undefined || category === "" ? {} : { category };
  await rest("POST", "/api/v2/forum/read/all", body);
  }

// forum.thread.follow / forum.thread.unfollow, by the verb.
export async function setFollowing(threadId: number, follow: boolean): Promise<void>
  {
  await rest(follow ? "POST" : "DELETE", `/api/v2/forum/threads/${threadId}/follow`);
  }

export type ThreadAction = "hide" | "unhide" | "lock" | "unlock" | "pin" | "unpin" | "move";

// forum.thread.moderate: hide/unhide, lock/unlock, pin/unpin, or move to
// a category. Moderators and admins only.
export async function moderateThread(threadId: number, action: ThreadAction, category?: string): Promise<Thread>
  {
  const body: Row = { action };
  if (action === "move")
    {
    body.category = category ?? "";
    }
  const row = rowOf(await rest("POST", `/api/v2/forum/threads/${threadId}/moderate`, body));
  const thread = threadOf(row);
  if (thread === null)
    {
    throw new Error("The server did not return the thread.");
    }
  return thread;
  }

// forum.post.moderate with the hide and unhide actions.
export async function moderatePost(postId: number, action: "hide" | "unhide"): Promise<Post>
  {
  const row = rowOf(await rest("POST", `/api/v2/forum/posts/${postId}/moderate`, { action }));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the post.");
    }
  return post;
  }

// forum.post.update is an RFC 7396 merge patch of `body`.
export async function updatePost(postId: number, body: string): Promise<Post>
  {
  const row = rowOf(await rest("PATCH", `/api/v2/forum/posts/${postId}`, { body }, undefined, "application/merge-patch+json"));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the post.");
    }
  return post;
  }

// forum.post.delete: a soft delete; the tombstone stays until restored.
export async function deletePost(postId: number): Promise<void>
  {
  await rest("DELETE", `/api/v2/forum/posts/${postId}`);
  }

// forum.post.report: a short reason to the moderators, 204. A second
// report of the same post by the same user is 409 already_reported.
export async function reportPost(postId: number, reason: string): Promise<void>
  {
  await rest("POST", `/api/v2/forum/posts/${postId}/report`, { reason });
  }

// forum.search: the posts matching `q`, one row per post with a snippet,
// paged.
export async function searchForum(q: string, page?: number): Promise<SearchList>
  {
  const params = new URLSearchParams({ q });
  if (page !== undefined && page > 1)
    {
    params.set("page", String(page));
    }
  const row = rowOf(await rest("GET", `/api/v2/forum/search?${params.toString()}`));
  return pageOf(row, (item) =>
    {
    if (typeof item.post_id !== "number")
      {
      return null;
      }
    return {
      threadId: numberOf(item.thread_id) ?? 0,
      threadSlug: stringOf(item.thread_slug),
      title: stringOf(item.title),
      category: categoryRefOf(item),
      postId: item.post_id,
      authorName: stringOf(item.author_name),
      author: optionalString(item.author),
      createdAt: stringOf(item.created_at),
      snippet: stringOf(item.snippet),
      };
    });
  }

// files.create: multipart with the session cookie, at the origin and
// outside /api/v2. `rest` sends JSON, so this call stands on its own and
// keeps the problem+json → ApiError contract.
export async function uploadFile(file: File, fetchImpl: FetchLike = fetch): Promise<Upload>
  {
  const form = new FormData();
  form.append("file", file);
  const response = await fetchImpl(apiUrl("/files"), { method: "POST", credentials: "same-origin", body: form });
  const text = await response.text();
  let parsed: Json = null;
  if (text !== "")
    {
    try
      {
      parsed = JSON.parse(text) as Json;
      }
    catch
      {
      parsed = null;
      }
    }
  if (!response.ok)
    {
    throw problemOf(parsed, response.status);
    }
  const row = rowOf(parsed);
  return {
    id: numberOf(row.id) ?? 0,
    markdown: stringOf(row.markdown),
    };
  }

// ---- stage 6 w2: follow ----
// Category follow, seen and the discussion mail settings (SPEC §26.6,
// §26.14). All take interactive credentials only; a signed-out caller
// gets 401, an unknown category 404. Follow and unfollow are idempotent.

// forum.category.follow: idempotent; a signed-out caller gets 401.
export async function followCategory(categoryId: number): Promise<void>
  {
  await rest("POST", `/api/v2/forum/categories/${categoryId}/follow`);
  }

// forum.category.unfollow: idempotent; following nothing is fine.
export async function unfollowCategory(categoryId: number): Promise<void>
  {
  await rest("DELETE", `/api/v2/forum/categories/${categoryId}/follow`);
  }

// forum.category.seen: moves `seen_at` of the caller's follow to now, so
// `new_thread_count` goes back to 0. The category page calls it once
// after it has loaded the first page of a followed category. Changes
// nothing when the caller does not follow the category. 204.
export async function seeCategory(categoryId: number): Promise<void>
  {
  await rest("POST", `/api/v2/forum/categories/${categoryId}/seen`);
  }

// DiscussSettings of forum.settings.get: `queue_mail` is `null` for
// anyone who is not a support engineer or an admin; `category_mail` is
// the mail rule for a new thread in a followed category (`immediate` by
// default). `forum_mail` false turns every forum mail off.
export type CategoryMail = "immediate" | "digest" | "off";

export type ForumSettings =
  {
  forumMail: boolean;
  queueMail: boolean | null;
  categoryMail: CategoryMail;
  };

// Reads a ForumSettings row into the page's shape; unknown mail values
// read as `immediate`.
function settingsOf(row: Row): ForumSettings
  {
  const mail = row.category_mail;
  return {
    forumMail: row.forum_mail === true,
    queueMail: typeof row.queue_mail === "boolean" ? row.queue_mail : null,
    categoryMail: mail === "digest" || mail === "off" ? mail : "immediate",
    };
  }

// forum.settings.get: the caller's mail settings.
export async function getForumSettings(): Promise<ForumSettings>
  {
  return settingsOf(rowOf(await rest("GET", "/api/v2/forum/settings")));
  }

// forum.settings.update: an RFC 7396 merge patch, like forum.post.update.
// A value outside immediate/digest/off is 400 `validation`.
export async function updateForumSettings(patch: { forum_mail?: boolean; category_mail?: CategoryMail }): Promise<void>
  {
  await rest("PATCH", "/api/v2/forum/settings", patch as unknown as Json, undefined, "application/merge-patch+json");
  }

// ── Moderation (SPEC §26.7, "Moderation built now") ─────────────────
// The moderator operations of the review queue, the reports, the mute
// and the delete-as-spammer. Moderators and admins only on the wire; a
// non-moderator's calls answer 403 (the pages read that as "Not found").

// forum.mod.counts: the two numbers of the header badge.
export type ModCounts =
  {
  review: number;
  reports: number;
  };

// One entry of the review queue (forum.review.next): the post, the
// thread it sits in (with its category), the post before it (null for a
// thread starter), and how many posts are still unreviewed.
export type ReviewItem =
  {
  post: Post;
  thread: { id: number; slug: string; title: string; category: CategoryRef };
  previous: Post | null;
  remaining: number;
  // The author card: join date and visible forum post count (null for a
  // deleted author).
  author: { joinedAt: string; postCount: number } | null;
  };

// forum.user.spam_preview: what a delete-as-spammer would remove.
export type SpamPreview =
  {
  threads: number;
  posts: number;
  tickets: number;
  };

// One row of the report list (forum.reports.list).
export type Report =
  {
  id: number;
  post: Post | null;
  thread: { id: number; slug: string; title: string } | null;
  reporter: string | null;
  reason: string;
  createdAt: string;
  resolvedBy: string | null;
  resolvedAt: string | null;
  };

export type ReportStatus = "open" | "resolved";

// forum.mod.counts: the review-queue and report counts for the badge.
export async function modCounts(): Promise<ModCounts>
  {
  const row = rowOf(await rest("GET", "/api/v2/forum/mod/counts"));
  return { review: numberOf(row.review) ?? 0, reports: numberOf(row.reports) ?? 0 };
  }

// The oldest visible forum post with `reviewed_at` unset and an id over
// `after` (the id of the post just handled), or null when the queue is
// empty (`{post: null, remaining: 0}` on the wire).
export async function reviewNext(after = 0): Promise<ReviewItem | null>
  {
  const suffix = after > 0 ? `?after=${after}` : "";
  const row = rowOf(await rest("GET", `/api/v2/forum/review/next${suffix}`));
  const post = postOf(rowOf(row.post));
  if (post === null)
    {
    return null;
    }
  const thread = rowOf(row.thread);
  return {
    post,
    thread:
      {
      id: numberOf(thread.id) ?? post.threadId,
      slug: stringOf(thread.slug) || post.threadSlug || "",
      title: stringOf(thread.title),
      category: categoryRefOf(thread),
      },
    previous: postOf(rowOf(row.previous)),
    remaining: numberOf(row.remaining) ?? 0,
    author: authorCardOf(row.author),
    };
  }

// Reads the author card of a review item; absent without a join date.
function authorCardOf(value: Json | undefined): { joinedAt: string; postCount: number } | null
  {
  const row = rowOf(value ?? null);
  const joinedAt = stringOf(row.joined_at);
  return joinedAt === "" ? null : { joinedAt, postCount: numberOf(row.post_count) ?? 0 };
  }

// forum.review.mark: idempotent, 204, not logged. "OK and next" and
// every review action except Edit call it before moving on.
export async function markReviewed(postId: number): Promise<void>
  {
  await rest("POST", `/api/v2/forum/review/${postId}`);
  }

// forum.user.mute: stop the account posting until the date-time; null
// unmutes. 204. A moderator cannot mute a moderator or an admin (403).
export async function muteUser(username: string, until: string | null): Promise<void>
  {
  await rest("POST", `/api/v2/forum/users/${encodeURIComponent(username)}/mute`, { until });
  }

// forum.user.spam_preview: the counts the confirmation dialog shows.
export async function spamPreview(username: string): Promise<SpamPreview>
  {
  const row = rowOf(await rest("GET", `/api/v2/forum/users/${encodeURIComponent(username)}/spam`));
  return { threads: numberOf(row.threads) ?? 0, posts: numberOf(row.posts) ?? 0, tickets: numberOf(row.tickets) ?? 0 };
  }

// forum.user.spam: the one-shot delete as spammer (SPEC §26.7). The
// preview call must have come first; the body carries `confirm: true`.
export async function deleteSpammer(username: string): Promise<void>
  {
  await rest("POST", `/api/v2/forum/users/${encodeURIComponent(username)}/spam`, { confirm: true });
  }

// forum.reports.list: one page of the report list, filtered by status.
export async function listReports(status: ReportStatus, page = 1): Promise<PageOf<Report>>
  {
  const params = new URLSearchParams({ status });
  if (page > 1)
    {
    params.set("page", String(page));
    }
  const row = rowOf(await rest("GET", `/api/v2/forum/reports?${params.toString()}`));
  return pageOf(row, reportOf);
  }

// Reads one report row; a row without a numeric `id` reads as null.
function reportOf(item: Row): Report | null
  {
  if (typeof item.id !== "number")
    {
    return null;
    }
  const thread = rowOf(item.thread);
  return {
    id: item.id,
    post: postOf(rowOf(item.post)),
    thread: typeof thread.id === "number"
      ? { id: thread.id, slug: stringOf(thread.slug), title: stringOf(thread.title) }
      : null,
    reporter: optionalString(item.reporter),
    reason: stringOf(item.reason),
    createdAt: stringOf(item.created_at),
    resolvedBy: optionalString(item.resolved_by),
    resolvedAt: optionalString(item.resolved_at),
    };
  }

// forum.report.resolve: marks a report resolved; 204.
export async function resolveReport(id: number): Promise<void>
  {
  await rest("POST", `/api/v2/forum/reports/${id}/resolve`);
  }

// Builds the ApiError of a failed upload from its problem+json body.
function problemOf(value: Json, status: number): ApiError
  {
  const row = rowOf(value);
  return new ApiError(
    {
    title: typeof row.title === "string" ? row.title : "Error",
    status,
    detail: typeof row.detail === "string" ? row.detail : "The upload failed.",
    code: typeof row.code === "string" ? row.code : "error",
    });
  }

// ---- stage 6 w1: edit and delete ----
// SPEC 26.14: the edit and delete operations, the revisions of a post
// and the moderator's restore. The operation ids are in the contract
// (docs/api/http-v2.openapi.yaml); every call goes through `rest`.

// The post object's `can` (SPEC 26.14): what the caller may do with the
// post now. Absent when the server does not send it (an older server,
// or a caller who may neither edit nor delete).
function postCanOf(value: Json | undefined): { edit: boolean; delete: boolean; deleteThread: boolean } | undefined
  {
  const row = rowOf(value ?? null);
  if (typeof row.edit !== "boolean" && typeof row.delete !== "boolean" && row.delete_thread !== true)
    {
    return undefined;
    }
  return { edit: row.edit === true, delete: row.delete === true, deleteThread: row.delete_thread === true };
  }

// One earlier version of a post (schema PostRevision): the Markdown
// before the edit, rendered, with who made the edit and when.
export type PostRevision =
  {
  id: number;
  body: string;
  html: string;
  editorName: string;
  editedAt: string;
  };

// Reads one PostRevision row.
function revisionOf(item: Row): PostRevision
  {
  return {
    id: numberOf(item.id) ?? 0,
    body: stringOf(item.body),
    html: stringOf(item.html),
    editorName: stringOf(item.editor_name),
    editedAt: stringOf(item.edited_at),
    };
  }

// forum.post.update: merge patch of `body` and, when the editor added
// uploads, `attachments` (an edit never removes one). The answer is the
// post with its new `edited_at`, `edited_by_role` and `revision_count`.
export async function updatePostBody(postId: number, body: string, attachments?: number[]): Promise<Post>
  {
  const payload: Row = { body };
  if (attachments !== undefined && attachments.length > 0)
    {
    payload.attachments = attachments;
    }
  const row = rowOf(await rest("PATCH", `/api/v2/forum/posts/${postId}`, payload, undefined, "application/merge-patch+json"));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the post.");
    }
  return post;
  }

// forum.post.revisions.list: the earlier versions, newest first, at
// most 100. The author, moderators and admins only; anyone else 404.
export async function listPostRevisions(postId: number): Promise<PostRevision[]>
  {
  const row = rowOf(await rest("GET", `/api/v2/forum/posts/${postId}/revisions`));
  return Array.isArray(row.items)
    ? row.items.filter((item): item is Row => Boolean(item) && typeof item === "object" && !Array.isArray(item)).map(revisionOf)
    : [];
  }

// forum.post.moderate with the `restore` action (SPEC 26.14): clears
// the post's deletion, and a deleted thread's with it. Allowed after
// the author's window.
export async function restorePost(postId: number): Promise<Post>
  {
  const row = rowOf(await rest("POST", `/api/v2/forum/posts/${postId}/moderate`, { action: "restore" }));
  const post = postOf(row);
  if (post === null)
    {
    throw new Error("The server did not return the post.");
    }
  return post;
  }
