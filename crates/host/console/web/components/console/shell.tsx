// The frame, after shadcn/ui's inset sidebar: the sidebar, the page on its own raised panel, and
// the top bar. On a phone the sidebar is a sheet.
import { type JSX, Scroll, Text, View } from "nsh";

import { IconButton } from "@/components/ui/button";
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/ui/menu";
import { Sheet, SheetContent } from "@/components/ui/sheet";
import { about, clock } from "@/features/spaces";
import { app, choose, has, leave, OF_CLUSTER, type Page, page, session, sidebarOpen, space, spaces, turnTo } from "@/features/state";
import { ChevronRight, Icon, type IconSource } from "@/lib/ui/icons";
import { colors } from "@/lib/ui/theme";
import * as glyphs from "./icons";
import { Mark, Small } from "./parts";

const ROW = "flex-row items-center gap-2 rounded-md hover:bg-sidebar-accent focus-visible:outline-2 focus-visible:outline-ring";

/** What opens a menu in the sidebar: a sign, a name and what it is. */
function Opener(props: { sign: JSX.Element; name: string; what: string; label: string }) {
  return (
    <View role="button" accessibilityLabel={props.label} class={`h-12 p-2 ${ROW}`}>
      {props.sign}
      <View class="min-w-0 flex-1">
        <Text class="truncate text-[14px] leading-[18px] font-medium text-foreground">
          {props.name}
        </Text>
        <Text class="truncate text-[12px] leading-[16px] text-muted-foreground">
          {props.what}
        </Text>
      </View>
      <Icon icon={glyphs.upDown} size={16} tint={colors.foreground} />
    </View>
  );
}

function SpaceSwitch() {
  const name = () => space()?.name ?? "Oleaph";
  const what = () => {
    const shown = space();
    return shown === null ? "No spaces" : about(shown);
  };
  return (
    <Menu>
      <MenuTrigger>
        <Opener
          sign={
            <View class="size-8 items-center justify-center rounded-lg bg-primary">
              <View class="size-[14px] rounded-full border-[2.5px] border-primary-foreground" />
            </View>
          }
          name={name()}
          what={what()}
          label={`Space ${name()}, ${what()}`}
        />
      </MenuTrigger>
      <MenuContent>
        <Each of={spaces()} key={({ id }) => id}>
          {(one) => (
            <MenuItem description={about(one())} onSelect={() => choose(one().id)}>
              {one().name}
            </MenuItem>
          )}
        </Each>
      </MenuContent>
    </Menu>
  );
}

function Operator() {
  const who = () => {
    const now = session();
    return now.state === "in" ? now.operator : "";
  };
  return (
    <Menu>
      <MenuTrigger>
        <Opener
          sign={
            <View class="size-8 items-center justify-center rounded-lg border border-border">
              <Icon icon={glyphs.people} size={16} tint={colors.foreground} />
            </View>
          }
          name="Operator"
          what={who()}
          label={`Operator ${who()}`}
        />
      </MenuTrigger>
      <MenuContent>
        <MenuItem onSelect={leave}>Sign out</MenuItem>
      </MenuContent>
    </Menu>
  );
}

const PLACES: { readonly [page in Page]: { readonly title: string; readonly icon: IconSource } } = {
  overview: { title: "Overview", icon: glyphs.grid },
  graph: { title: "Graph", icon: glyphs.network },
  logs: { title: "Logs", icon: glyphs.lines },
  committee: { title: "Committee", icon: glyphs.people },
  apps: { title: "Apps", icon: glyphs.boxes },
  link: { title: "Link repository", icon: glyphs.boxes },
  nodes: { title: "Nodes", icon: glyphs.server },
  shards: { title: "Shards", icon: glyphs.columns },
  events: { title: "Events", icon: glyphs.pulse },
  github: { title: "GitHub", icon: glyphs.branch },
};

/** The page that another is reached from, if the sidebar does not have it. */
const PARENTS: { readonly [page in Page]?: Page } = { link: "apps" };

/** What the sidebar has of a space: some of it only of one kind. */
const OF_SPACE = ["overview", "graph", "logs", "committee", "apps"] as const;

function PlaceLink(props: { to: Page }) {
  const shown = () => page() === props.to || PARENTS[page()] === props.to;
  const place = PLACES[props.to];
  return (
    <View
      role="link"
      accessibilityLabel={place.title}
      accessibilityState={{ selected: shown() }}
      onPress={() => turnTo(props.to)}
      class={`h-8 px-2 max-md:h-11 ${ROW} ${shown() ? "bg-sidebar-accent" : ""}`}
    >
      <Icon icon={place.icon} size={16} tint={colors.foreground} />
      <Text class={`text-[14px] leading-[20px] text-foreground ${shown() ? "font-medium" : ""}`}>{place.title}</Text>
    </View>
  );
}

function Places(props: { title: string; of: readonly Page[] }) {
  return (
    <View class="p-2">
      <View class="h-8 justify-center px-2">
        <Text class="text-[12px] leading-[16px] font-medium text-muted-foreground">{props.title}</Text>
      </View>
      <View web={{ element: "nav" }} accessibilityLabel={props.title} class="gap-1">
        <Each of={props.of} key={(to) => to}>
          {(to) => <PlaceLink to={to()} />}
        </Each>
      </View>
    </View>
  );
}

function SidebarBody() {
  return (
    <>
      <View class="p-2">
        <SpaceSwitch />
      </View>
      <Scroll class="min-h-0 flex-1">
        <Places title="Space" of={OF_SPACE.filter((to) => has(space(), to))} />
        <Places title="Cluster" of={OF_CLUSTER} />
      </Scroll>
      <View class="p-2">
        <Operator />
      </View>
    </>
  );
}

/** Which node tells what is shown, and as of when. */
function Teller() {
  const told = () => {
    const now = session();
    if (now.state !== "in") {
      return "";
    }
    const { asOf, node } = now.overview;
    return now.away === null
      ? `Node ${node.id} · ${clock(asOf)}`
      : `Node ${node.id} · No response · ${clock(asOf)}`;
  };
  const away = () => {
    const now = session();
    return now.state === "in" && now.away !== null;
  };
  return (
    <View class="ml-auto shrink-0 flex-row items-center gap-2">
      <Mark tone={away() ? "bad" : "ok"} />
      <Small>{told()}</Small>
    </View>
  );
}

/** A page above the one that is shown. A phone has room for the nearest only. */
function Above(props: { children: string; onPress: () => void; class?: string }) {
  return (
    <View class={`min-w-0 flex-row items-center gap-1.5 ${props.class ?? ""}`}>
      <View
        role="link"
        accessibilityLabel={`Back to ${props.children}`}
        onPress={props.onPress}
        class="min-w-0 rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
      >
        <Text class="truncate text-[14px] leading-[20px] text-muted-foreground hover:text-foreground">{props.children}</Text>
      </View>
      <Icon icon={ChevronRight} size={14} tint={colors.mutedForeground} />
    </View>
  );
}

/** Where the page stands: those above it, and its own name. */
function Path() {
  const inside = () => page() === "link" || (page() === "apps" && app() !== null);
  const name = () => (page() === "apps" ? app() : null) ?? PLACES[page()].title;
  return (
    <View web={{ element: "nav" }} accessibilityLabel="Path" class="min-w-0 flex-row items-center gap-1.5">
      <If when={inside()}>
        <Above onPress={() => turnTo("apps")} class={page() === "link" && app() !== null ? "max-md:hidden" : ""}>
          Apps
        </Above>
      </If>
      <If when={page() === "link" ? app() : null}>
        {(linked) => <Above onPress={() => turnTo("apps", linked())}>{linked()}</Above>}
      </If>
      <Text class="truncate text-[14px] leading-[20px] font-medium text-foreground">{name()}</Text>
    </View>
  );
}

function TopBar() {
  return (
    <View class="h-12 flex-row items-center gap-2 border-b border-border px-6 max-md:h-14 max-md:pr-4 max-md:pl-2">
      <View class="md:hidden">
        <IconButton accessibilityLabel="Open the menu" icon={glyphs.panel} onPress={() => sidebarOpen.set(true)} />
      </View>
      <Path />
      <Teller />
    </View>
  );
}

export function Shell(props: { children: JSX.Element }) {
  return (
    <View class="flex-1 bg-sidebar">
      <View class="min-h-0 flex-1 flex-row">
        <View class="w-64 max-md:hidden">
          <SidebarBody />
        </View>
        <View class="m-2 ml-0 min-w-0 flex-1 overflow-hidden rounded-xl border border-border bg-background shadow-sm max-md:m-0 max-md:rounded-none max-md:border-0">
          <TopBar />
          <Scroll class="min-h-0 flex-1">
            <View web={{ element: "main" }} class="w-full max-w-[1280px] self-center p-6 max-md:p-4">
              {props.children}
            </View>
          </Scroll>
        </View>
      </View>
      <Sheet open={sidebarOpen()} onOpenChange={(open) => sidebarOpen.set(open)}>
        <SheetContent
          side="left"
          scroll={false}
          accessibilityLabel="Menu"
          class="w-72 bg-sidebar"
          style={{ padding: 0 }}
        >
          <View class="flex-1">
            <SidebarBody />
          </View>
        </SheetContent>
      </Sheet>
    </View>
  );
}
