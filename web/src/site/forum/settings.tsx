// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { Mail } from "lucide-react";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { PageHeader } from "@/components/page-header";
import { SectionCard } from "@/components/section-card";
import { errorDetail } from "../../rpc";
import { getForumSettings, updateForumSettings, type CategoryMail, type ForumSettings } from "./api";
import { ForumLoading, ForumPage, SignInCard, useNoIndex } from "./common";

// /forum/settings (SPEC §26.6, §26.14): the caller's discussion mail
// settings. Round w2 carries the category mail choice; `forum_mail` and
// `queue_mail` stay as the server holds them. Signed in; a signed-out
// visitor gets the sign-in card with `return_to`.

// The category mail choices of SPEC §26.14 decision 5: a new thread in a
// followed category mails at once (up to the daily cap), queues for the
// daily digest, or mails nothing.
const CHOICES: { value: CategoryMail; label: string }[] =
  [
  { value: "immediate", label: "Immediate" },
  { value: "digest", label: "Daily digest" },
  { value: "off", label: "Off" },
  ];

export function ForumSettingsPage({ signedIn }: { signedIn: boolean })
  {
  useNoIndex();
  const [settings, setSettings] = useState<ForumSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() =>
    {
    if (!signedIn)
      {
      return;
      }
    let gone = false;
    setError(null);
    getForumSettings()
      .then((row) =>
        {
        if (!gone)
          {
          setSettings(row);
          }
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The settings could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [signedIn, attempt]);

  if (!signedIn)
    {
    return (
      <ForumPage>
        <PageHeader title="Forum settings" />
        <SignInCard returnPath="/forum/settings" title="Sign in to change your forum settings" />
      </ForumPage>
      );
    }

  // Saves the category mail choice as a merge patch and updates the
  // local state to match.
  async function choose(next: string)
    {
    if (settings === null)
      {
      return;
      }
    const value: CategoryMail = next === "digest" || next === "off" ? next : "immediate";
    setBusy(true);
    setError(null);
    try
      {
      await updateForumSettings({ category_mail: value });
      setSettings({ ...settings, categoryMail: value });
      setSaved(true);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The setting was not saved."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <ForumPage>
      <PageHeader title="Forum settings" />
      {error === null ? null : (
        <p role="alert" className="text-sm text-status-error" data-settings-error>
          {error}{" "}
          <button type="button" className="underline hover:text-foreground" onClick={() => setAttempt((value) => value + 1)}>
            Retry
          </button>
        </p>
        )}
      {error !== null ? null : settings === null ? <ForumLoading rows={2} /> : (
        <SectionCard
        title="Mail"
        icon={<Mail />}
        description="How the forum mails you about the threads and categories you follow."
        >
          <div className="flex flex-col gap-1" data-category-mail-setting>
            <Label htmlFor="category-mail">New topics in followed categories</Label>
            <Select
            value={settings.categoryMail}
            onValueChange={(next) => next !== null && void choose(next)}
            disabled={!settings.forumMail || busy}
            >
              <SelectTrigger id="category-mail" className="w-64" data-category-mail>
                {/* Base UI renders the raw value when closed; the page
                shows the choice's label. */}
                <SelectValue>{CHOICES.find((choice) => choice.value === settings.categoryMail)?.label}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                {CHOICES.map((choice) => (
                  <SelectItem key={choice.value} value={choice.value}>{choice.label}</SelectItem>
                  ))}
              </SelectContent>
            </Select>
            {settings.forumMail ? null : (
              // forum_mail false turns every forum mail off, the
              // category mail included (SPEC §26.14).
              <p className="text-sm text-muted-foreground" data-forum-mail-off>
                Forum mail is off
              </p>
              )}
          </div>
          {saved ? <p className="text-sm text-muted-foreground" data-settings-saved>Saved.</p> : null}
        </SectionCard>
        )}
    </ForumPage>
    );
  }
