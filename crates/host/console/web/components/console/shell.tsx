// The frame, after shadcn/ui's inset sidebar: the sidebar, the page on its own raised panel, and
// the top bar. On a phone the sidebar is a sheet.
import { type JSX, Scroll, Text, View } from "nsh";

import { IconButton } from "@/components/ui/button";
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/ui/menu";
import { Sheet, SheetContent } from "@/components/ui/sheet";
import { about, clock } from "@/features/spaces";
import { choose, leave, type Page, page, session, sidebarOpen, space, spaces, turnTo } from "@/features/state";
import { Icon, type IconSource } from "@/lib/ui/icons";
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
  committee: { title: "Committee", icon: glyphs.people },
  nodes: { title: "Nodes", icon: glyphs.server },
  shards: { title: "Shards", icon: glyphs.columns },
};

function PlaceLink(props: { to: Page }) {
  const shown = () => page() === props.to;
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
        <Places title="Space" of={space()?.assurance === "bft" ? ["overview", "committee"] : ["overview"]} />
        <Places title="Cluster" of={["nodes", "shards"]} />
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
    <View class="ml-auto flex-row items-center gap-2">
      <Mark tone={away() ? "bad" : "ok"} />
      <Small>{told()}</Small>
    </View>
  );
}

function TopBar() {
  return (
    <View class="h-12 flex-row items-center gap-2 border-b border-border px-6 max-md:h-14 max-md:pr-4 max-md:pl-2">
      <View class="md:hidden">
        <IconButton accessibilityLabel="Open the menu" icon={glyphs.panel} onPress={() => sidebarOpen.set(true)} />
      </View>
      <Text class="text-[14px] leading-[20px] font-medium text-foreground">{PLACES[page()].title}</Text>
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
