// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// One article of the old site, at its old address, under a note that says
// how old it is. Nothing a user can write reaches this HTML: the files are
// part of the source.
import { OLD_PAGES, type OldSlug } from "../old/pages";

const TEXTS = import.meta.glob<string>("../old/*.html", { query: "?raw", import: "default", eager: true });

export function OldPage({ slug }: { slug: OldSlug })
  {
  const { title, date } = OLD_PAGES[slug];
  return (
    <div className="mx-auto w-full max-w-4xl px-4 py-12 sm:py-16">
      <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">{title}</h1>
      <p className="mt-3 text-sm text-muted-foreground">{date}. This is an old page, kept for reference. It may no longer be correct.</p>
      <div
        className="mt-8 flex flex-col gap-4 leading-relaxed break-words text-muted-foreground [&_a]:text-link [&_a]:underline [&_a]:underline-offset-4 [&_blockquote]:flex [&_blockquote]:flex-col [&_blockquote]:gap-4 [&_h2]:mt-4 [&_h2]:text-xl [&_h2]:font-semibold [&_h2]:text-foreground [&_ol]:list-decimal [&_ol]:space-y-3 [&_ol]:pl-6 [&_pre]:overflow-x-auto [&_pre]:rounded-lg [&_pre]:bg-muted [&_pre]:p-4 [&_pre]:text-sm [&_ul]:list-disc [&_ul]:space-y-1 [&_ul]:pl-6"
        dangerouslySetInnerHTML={{ __html: TEXTS[`../old/${slug}.html`] ?? "" }}
      />
    </div>
    );
  }
