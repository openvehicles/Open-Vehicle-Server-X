// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The account page (ui-plan §3, Account). Every /account route renders this
// one page; the path picks the tab: /account, /account/security,
// /account/sessions and /account/keys. The session context supplies the
// server flags the security tab needs.

import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { KeyRound, Mail, Trash2, UserCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { CardGrid } from "@/components/card-grid";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { PageHeader } from "@/components/page-header";
import { PageTabs, TabsContent } from "@/components/page-tabs";
import { FactTable } from "@/components/fact-table";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { useReauth } from "../components/reauth";
import { TotpCodeField } from "../components/totp-code-field";
import { absoluteTime } from "../lib/time";
import { setNotice } from "../lib/notice";
import { totpMessage } from "../lib/totp-error";
import { ApiError, errorDetail } from "../rpc";
import { useSession, deleteAccount, fetchCurrentUser, savePassword, updateEmail, type UserInfo } from "../session";
import { AccountSecurity } from "./account-security";
import { ApiKeys } from "./api-keys";
import { Sessions } from "./sessions";
import type { Place, AccountTab } from "../router";
import { crumbsFor } from "../shell";

// Formats a timestamp for the facts table, falling back to the raw value.
function formatDate(value: string): string
  {
  const formatted = absoluteTime(value);
  return formatted === "" ? value : formatted;
  }

// Round w5: the account settings home. Everything shown comes from
// `me.get`, so the details card states what the account carries and
// nothing more — no invented session data. Review 4 (F6/F13): a
// passwordless account (me.get has_password false) is never offered a
// password form — its first password comes from the sign-in page's reset
// link — no user-facing string names an operation, and the card carries no
// developer narration.
export function Account({ tab = "profile", go, onDeleted }: { tab?: AccountTab; go?: (place: Place) => void; onDeleted?: () => void })
  {
  const session = useSession();
  const [user, setUser] = useState<UserInfo | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  // Email change (SPEC §9.1, decision D3-10).
  const [newEmail, setNewEmail] = useState("");
  const [emailPassword, setEmailPassword] = useState("");
  // The two-factor code beside the inline current_password (SPEC §9.2):
  // shown when me.get reports TOTP, or opened by a late totp_required.
  const [emailCode, setEmailCode] = useState("");
  const [emailTotpRequired, setEmailTotpRequired] = useState(false);
  const [emailError, setEmailError] = useState<string | null>(null);
  const [emailBusy, setEmailBusy] = useState(false);
  const [pendingEmail, setPendingEmail] = useState<string | null>(null);
  const [noPasswordGuidance, setNoPasswordGuidance] = useState(false);
  // The password form posts me.password.set. It is only offered to an
  // account that has a password (review 4, F6): such an account proves its
  // current password; an account without one gets its first password from
  // the sign-in page's reset link instead.
  const [currentPassword, setCurrentPassword] = useState("");
  const [nextPassword, setNextPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [passwordCode, setPasswordCode] = useState("");
  const [passwordTotpRequired, setPasswordTotpRequired] = useState(false);
  const [passwordError, setPasswordError] = useState<string | null>(null);
  const [passwordBusy, setPasswordBusy] = useState(false);
  const [passwordSaved, setPasswordSaved] = useState(false);
  // SPEC §9.1 "Removing an account": the danger zone. The username typed by
  // hand is the only guard; the server does the rest, behind a recent
  // re-authentication.
  const { reauth, modal } = useReauth();
  // The code field shows when me.get reports TOTP for the account, or when
  // the server asked for a code anyway (the status was stale).
  const showEmailTotp = (user?.totpEnabled ?? false) || emailTotpRequired;
  const showPasswordTotp = (user?.totpEnabled ?? false) || passwordTotpRequired;
  const [confirmName, setConfirmName] = useState("");
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  // The Password tab has no route of its own (the router keeps the four
  // /account paths); it lives in this page's local state and follows the
  // Profile route. When the route's tab changes — back, forward, the
  // sidebar — the local choice clears.
  const [localTab, setLocalTab] = useState<string | null>(null);
  const seenTab = useRef(tab);
  if (seenTab.current !== tab)
    {
    seenTab.current = tab;
    setLocalTab(null);
    }
  const shownTab = localTab ?? tab;

  // Switch tab: Password stays local (no route of its own); the rest
  // navigate to their /account route.
  function selectTab(next: string): void
    {
    if (next === "password")
      {
      // The password form rides the /account (Profile) route.
      seenTab.current = "profile";
      setLocalTab("password");
      go?.({ name: "account", tab: "profile" });
      return;
      }
    setLocalTab(null);
    go?.({ name: "account", tab: next as AccountTab });
    }

  // Fetch me.get into state; on failure keep the retry button visible.
  async function load()
    {
    setLoadFailed(false);
    try
      {
      setUser(await fetchCurrentUser());
      }
    catch
      {
      setUser(null);
      setLoadFailed(true);
      }
    }

  useEffect(() =>
    {
    void load();
    }, []);

  // me.update with the new address, behind the re-auth wrapper; maps every
  // failure to the card's inline error or guidance.
  async function submitEmail(event: FormEvent)
    {
    event.preventDefault();
    if (user === null)
      {
      return;
      }
    const address = newEmail.trim();
    if (address === "")
      {
      setEmailError("Enter the new email address.");
      return;
      }
    if (!/^[^@\s]+@[^@\s]+$/.test(address))
      {
      setEmailError("Enter a valid email address.");
      return;
      }
    if (emailPassword === "")
      {
      // Client-side first: without it the server answers 403 anyway.
      setEmailError("Enter your current password.");
      return;
      }
    if (showEmailTotp && emailCode.trim() === "")
      {
      setEmailError("Enter your two-factor code.");
      return;
      }
    setEmailBusy(true);
    setEmailError(null);
    setNoPasswordGuidance(false);
    try
      {
      await reauth(() => updateEmail(address, emailPassword, emailCode.trim()));
      // The pending change is deliberately not visible in me.get (the
      // contract says so): this optimistic state is all the UI can show,
      // and it lives for this visit only.
      setPendingEmail(address);
      setNewEmail("");
      setEmailPassword("");
      setEmailCode("");
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.status === 429)
        {
        // SPEC §9.2: the inline password check counts against the login
        // throttle, so a form submit can be throttled like a sign-in.
        setEmailError("Too many tries. Wait a minute and try again.");
        }
      else if (caught instanceof ApiError && caught.status === 401 && caught.code === "totp_required")
        {
        // The account has TOTP and sent no code — me.get's status was
        // stale. Open the field and keep everything typed so far.
        setEmailTotpRequired(true);
        setEmailError("Enter the code from your authenticator app.");
        }
      else if (caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid"))
        {
        // G1: a replayed code gets its own sentence once the server sends
        // it; a wrong code stays plain.
        setEmailError(totpMessage(caught.code, "The code was not accepted."));
        }
      else if (caught instanceof ApiError && caught.status === 403 && (!user.hasPassword || /has no password/i.test(caught.message)))
        {
        // Review S5 / D3-11 and review 4, F6: a passwordless account must
        // get a password before it can change its email — and the first
        // password comes from the reset link, not from any form here. The
        // server's own 403 names an operation id; the guidance below says
        // the same thing in plain words.
        setNoPasswordGuidance(true);
        }
      else if (caught instanceof ApiError && caught.status === 401 && caught.code === "invalid_credentials")
        {
        // Review 3, U4: the server's 401 text talks about a username this
        // form does not have. The field that failed is the current
        // password, so the form says exactly that.
        setEmailError("The current password is wrong.");
        }
      else
        {
        // Covers email_taken (409) and everything else; the server's own
        // text stays visible.
        setEmailError(errorDetail(caught, "The email address was not changed."));
        }
      }
    finally
      {
      setEmailBusy(false);
      }
    }

  // me.password.set behind the re-auth wrapper; validates client-side and
  // maps failures to the form's inline error.
  async function submitPassword(event: FormEvent)
    {
    event.preventDefault();
    if (user === null)
      {
      return;
      }
    if (nextPassword.length < 10)
      {
      setPasswordError("The password must be at least 10 characters.");
      return;
      }
    if (nextPassword === user.username)
      {
      setPasswordError("The password must not be the same as the username.");
      return;
      }
    if (nextPassword !== confirmPassword)
      {
      setPasswordError("The two new passwords do not match.");
      return;
      }
    // The form is only offered to an account that has a password (review 4,
    // F6), so the current password is always required here.
    if (currentPassword === "")
      {
      setPasswordError("Enter your current password.");
      return;
      }
    if (showPasswordTotp && passwordCode.trim() === "")
      {
      setPasswordError("Enter your two-factor code.");
      return;
      }
    setPasswordBusy(true);
    setPasswordError(null);
    setPasswordSaved(false);
    try
      {
      await reauth(() => savePassword(currentPassword, nextPassword, passwordCode.trim()));
      setCurrentPassword("");
      setNextPassword("");
      setConfirmPassword("");
      setPasswordCode("");
      setPasswordSaved(true);
      setUser(await fetchCurrentUser());
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.status === 429)
        {
        setPasswordError("Too many tries. Wait a minute and try again.");
        }
      else if (caught instanceof ApiError && caught.status === 401 && caught.code === "totp_required")
        {
        setPasswordTotpRequired(true);
        setPasswordError("Enter the code from your authenticator app.");
        }
      else if (caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid"))
        {
        setPasswordError(totpMessage(caught.code, "The code was not accepted."));
        }
      else if (caught instanceof ApiError && caught.status === 403 && /has no password/i.test(caught.message))
        {
        // Review 4, F6: the server's first-password refusal names an
        // operation id. The form is hidden for such accounts, so this only
        // surfaces on a stale view; map the sentence to plain words and
        // refresh — me.get then reports no password and the card hides the
        // form on its own.
        setPasswordError("The password was not changed. This account has no password; a new one comes from the \"Forgot password?\" link on the sign-in page.");
        void load();
        }
      else
        {
        setPasswordError(errorDetail(caught, "The password was not changed."));
        }
      }
    finally
      {
      setPasswordBusy(false);
      }
    }

  // SPEC §9.1: delete this account. On 204 the server has already closed
  // every session, including this one; the page leaves the notice for the
  // sign-in page and lets the shell end the client session.
  async function submitDelete(event: FormEvent)
    {
    event.preventDefault();
    if (user === null || confirmName !== user.username)
      {
      return;
      }
    setDeleteBusy(true);
    setDeleteError(null);
    try
      {
      await reauth(() => deleteAccount());
      setNotice("Your account was deleted.");
      onDeleted?.();
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.code === "last_admin")
        {
        setDeleteError("You are the last admin. Make another user an admin first.");
        }
      else
        {
        setDeleteError(errorDetail(caught, "The account was not deleted."));
        }
      }
    finally
      {
      setDeleteBusy(false);
      }
    }

  return (
    <PageTabs
    value={shownTab}
    onValueChange={selectTab}
    header={<PageHeader title="My Account" description="Your sign-in details, password and sessions." breadcrumbs={crumbsFor({ name: "account", tab }, go ?? (() => undefined))} />}
    tabs=
      {[
      { value: "profile", label: "Profile" },
      { value: "password", label: "Password" },
      { value: "security", label: "Security" },
      { value: "keys", label: "API keys" },
      { value: "sessions", label: "Sessions" },
      ]}
    >
      <TabsContent value="profile">
        <CardGrid>
          <SectionCard title="Profile" icon={<UserCircle />} description="What this account carries.">
              {loadFailed ? (
                <div className="flex flex-col gap-2">
                  <p className="text-sm text-status-error">The account details could not be loaded.</p>
                  <Button variant="outline" className="self-start" onClick={() => void load()}>Retry</Button>
                </div>
              ) : user === null ? (
                <p role="status" className="text-sm text-muted-foreground">Loading…</p>
              ) : (
                <FactTable
                  items=
                    {[
                    { label: "Username", value: user.username },
                    { label: "Password", value: user.hasPassword ? "Set" : "Not set" },
                    { label: "Two-factor", value: user.totpEnabled ? "On" : "Off" },
                    { label: "Role", value: user.admin ? "Administrator" : "Member" },
                    { label: "Member since", value: user.createdAt === "" ? "—" : formatDate(user.createdAt) },
                    // G5: the server writes last_login_at on every
                    // successful sign-in; an older server leaves it null
                    // and the row reads "Not recorded yet".
                    { label: "Last sign-in", value: user.lastLoginAt === null ? "Not recorded yet" : <RelativeTime at={user.lastLoginAt} empty="Not recorded yet" /> },
                    ]}
                  />
                )}
          </SectionCard>
          <SectionCard title="Email address" icon={<Mail />} description="Changing the address sends a confirmation link to the new one; the current address stays in use until it confirms." data-section="email">
            {user === null && !loadFailed ? (
              <p role="status" className="text-sm text-muted-foreground">Loading…</p>
            ) : pendingEmail !== null ? (
              <div className="flex flex-col gap-2 rounded-md border px-3 py-3" data-email-pending>
                <p className="text-sm font-medium">Check your new address to confirm.</p>
                <p className="text-sm text-muted-foreground">A confirmation link is on its way to {pendingEmail}. The current address stays in use until the new one confirms.</p>
                <p className="text-xs text-muted-foreground">This page keeps showing the current address until the change completes.</p>
              </div>
            ) : (
              <>
                {user !== null ? (
                  <FactTable
                    items=
                      {[{
                      label: "Current address",
                      value: <span data-account-email>{user.email === null ? "None" : user.email}</span>,
                      }]}
                  />
                ) : null}
                {noPasswordGuidance ? (
                  <div className="rounded-md border px-3 py-2" data-email-guidance>
                    <p className="text-sm">This account does not have a password, so the email address cannot be changed yet. A new one comes from the "Forgot password?" link on the sign-in page; the confirmation link is sent to the account's mailbox.</p>
                  </div>
                ) : null}
                <form className="flex flex-col gap-3" onSubmit={(event) => void submitEmail(event)}>
                  <Label htmlFor="new-email">New email address</Label>
                  <Input id="new-email" type="email" autoComplete="email" value={newEmail} onChange={(event) => setNewEmail(event.target.value)} className="w-full max-w-md" />
                  <Label htmlFor="email-current-password">Current password</Label>
                  <Input id="email-current-password" type="password" autoComplete="current-password" maxLength={1024} value={emailPassword} onChange={(event) => setEmailPassword(event.target.value)} className="w-full max-w-md" />
                  {showEmailTotp ? (
                    <TotpCodeField id="email-totp" label="Authenticator code" hintId="email-totp-hint" code={emailCode} onCodeChange={setEmailCode} />
                  ) : null}
                  {emailError === null ? null : <p className="text-sm text-status-error">{emailError}</p>}
                  <Button type="submit" className="self-start" disabled={emailBusy || user === null}>Change email address</Button>
                </form>
              </>
            )}
          </SectionCard>
          {user === null ? null : (
            <div data-section="danger" className="xl:col-span-2">
              <SectionCard title="Danger zone" icon={<Trash2 />} description="Deleting the account removes it for good: this account, its vehicles with their history, the API keys and all sign-in sessions. This cannot be undone.">
                <p className="text-sm text-muted-foreground">Type the username <span className="text-foreground">{user.username}</span> to confirm.</p>
                <form className="flex flex-col gap-3" onSubmit={(event) => void submitDelete(event)}>
                  <Label htmlFor="delete-confirm">Username</Label>
                  <Input id="delete-confirm" autoComplete="off" maxLength={64} value={confirmName} onChange={(event) => setConfirmName(event.target.value)} className="w-full max-w-md" />
                  {deleteError === null ? null : <p className="text-sm text-status-error" data-delete-error>{deleteError}</p>}
                  <Button type="submit" variant="destructive" className="self-start" disabled={deleteBusy || confirmName !== user.username}>Delete my account</Button>
                </form>
              </SectionCard>
            </div>
          )}
        </CardGrid>
      </TabsContent>
      <TabsContent value="password">
        <div data-section="password" className="max-w-2xl">
          <SectionCard
            title="Password"
            icon={<KeyRound />}
            description={user !== null && !user.hasPassword
              ? "This account has no password. A new one comes from the \"Forgot password?\" link on the sign-in page; the confirmation link is sent to the account's mailbox."
              : "Change the password used to sign in."}
          >
            {user === null && !loadFailed ? (
              <p role="status" className="text-sm text-muted-foreground">Loading…</p>
            ) : user !== null && !user.hasPassword ? (
              /* Review 4, F6: no form at all — the first password comes
              from the reset link, not from this page. An account without
              an email address cannot use the reset link, so it says who
              can help. */
              user.email === null
                ? <p className="text-sm text-muted-foreground">This account has no email address, so ask an administrator to set a password.</p>
                : null
            ) : (
              <form className="flex flex-col gap-3" onSubmit={(event) => void submitPassword(event)}>
                {user !== null && user.hasPassword ? (
                  <>
                    <Label htmlFor="password-current">Current password</Label>
                    <Input id="password-current" type="password" autoComplete="current-password" maxLength={1024} value={currentPassword} onChange={(event) => setCurrentPassword(event.target.value)} className="w-full max-w-md" />
                  </>
                ) : null}
                {showPasswordTotp ? (
                  <TotpCodeField id="password-totp" label="Authenticator code" hintId="password-totp-hint" code={passwordCode} onCodeChange={setPasswordCode} />
                ) : null}
                <Label htmlFor="password-new">New password</Label>
                {/* The contract caps the password at 1024 characters (PasswordSetRequest). */}
                <Input id="password-new" type="password" autoComplete="new-password" maxLength={1024} aria-describedby="account-password-hint" value={nextPassword} onChange={(event) => setNextPassword(event.target.value)} className="w-full max-w-md" />
                <p id="account-password-hint" className="text-sm text-muted-foreground">At least 10 characters, and not the same as the username.</p>
                <Label htmlFor="password-confirm">Confirm password</Label>
                <Input id="password-confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} className="w-full max-w-md" />
                {confirmPassword !== "" && nextPassword !== confirmPassword ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
                {passwordError === null ? null : <p className="text-sm text-status-error">{passwordError}</p>}
                {passwordSaved ? <p className="text-sm text-status-ok" role="status">Password saved.</p> : null}
                <Button type="submit" className="self-start" disabled={passwordBusy || nextPassword === "" || nextPassword !== confirmPassword}>Change password</Button>
              </form>
            )}
          </SectionCard>
        </div>
      </TabsContent>
      <TabsContent value="security">
        <AccountSecurity passkeys={session.auth?.passkeys} admin={session.account?.admin} apiKeys={false} />
      </TabsContent>
      <TabsContent value="keys">
        <ApiKeys admin={session.account?.admin} />
      </TabsContent>
      <TabsContent value="sessions">
        <Sessions onSessionGone={session.endSession} />
      </TabsContent>
      {modal}
    </PageTabs>
    );
  }
