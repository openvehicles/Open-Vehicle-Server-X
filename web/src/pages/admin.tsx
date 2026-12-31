// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 admin screens. The page frame (breadcrumb, title, tab strip)
// lives here, below the top bar; the sections are route-backed (W1):
// `/admin/users`, `/admin/users/:username`, `/admin/vehicles`,
// `/admin/server`, `/admin/broadcast`. The user detail page has its own
// tabs — Profile, Vehicles, Sessions, API keys, Security — under the
// Admin > Users > name breadcrumb, so the admin section tabs (Users,
// Vehicles, Server) no longer sit above one user's details. The Users and
// Vehicles tab labels carry the server's `total` ("Users · 6,201", round
// ui8); the lists report it when a page arrives.

import { PageHeader } from "@/components/page-header";
import { PageTabs, TabsContent } from "@/components/page-tabs";
import type { ReactNode } from "react";
import { useState } from "react";
import type { AdminSection, Place } from "../router";
import { crumbsFor, titleFor } from "../shell";
import { formatCount } from "./api";
import { AdminServer } from "./admin-server";
import { AdminBroadcast } from "./admin-broadcast";
import { AdminUserDetail } from "./admin-user-detail";
import { AdminUsers } from "./admin-users";
import { AdminVehicles } from "./admin-vehicles";

// The Admin page: the section the route asks for, under the shared frame.
export function Admin({ go, section = "users", user, q, description }: {
  go: (place: Place) => void;
  section?: AdminSection;
  user?: string;
  q?: string;
  description?: ReactNode;
  })
  {
  const [usersTotal, setUsersTotal] = useState<number | null>(null);
  const [vehiclesTotal, setVehiclesTotal] = useState<number | null>(null);
  const detail = section === "users" && user !== undefined && user !== "";
  // The user detail page fills the title row: the Enabled badge after the
  // name, the Disable button with the page actions.
  const [userHeader, setUserHeader] = useState<{ badge: ReactNode; actions: ReactNode } | null>(null);
  if (detail)
    {
    const place: Place = { name: "admin", section, user, q };
    return (
      <div className="flex min-w-0 flex-col gap-4">
        <PageHeader
          title={titleFor(place)}
          breadcrumbs={crumbsFor(place, go)}
          description={description}
          badge={userHeader?.badge}
          actions={userHeader?.actions}
        />
        <AdminUserDetail go={go} username={user} onHeader={setUserHeader} />
      </div>
      );
    }
  const place: Place = { name: "admin", section, q };
  return (
    <PageTabs
      value={section}
      onValueChange={(value) => go({ name: "admin", section: value as AdminSection })}
      header=
        {<PageHeader
          title={titleFor(place)}
          breadcrumbs={crumbsFor(place, go)}
          description={description}
        />}
      tabs=
        {[
        { value: "users", label: usersTotal === null ? "Users" : `Users · ${formatCount(usersTotal)}` },
        { value: "vehicles", label: vehiclesTotal === null ? "Vehicles" : `Vehicles · ${formatCount(vehiclesTotal)}` },
        { value: "server", label: "Server" },
        // SPEC §33.12: the broadcast section, after Users, Vehicles and Server.
        { value: "broadcast", label: "Broadcast" },
        ]}
    >
      <TabsContent value="users">
        <AdminUsers onTotal={setUsersTotal} />
      </TabsContent>
      <TabsContent value="vehicles">
        <AdminVehicles go={go} onTotal={setVehiclesTotal} />
      </TabsContent>
      <TabsContent value="server">
        <AdminServer />
      </TabsContent>
      <TabsContent value="broadcast">
        <AdminBroadcast />
      </TabsContent>
    </PageTabs>
    );
  }
