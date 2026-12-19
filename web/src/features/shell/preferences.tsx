import { createColorScheme, createLocalStorage, createPreference } from "@ui-sdk/core";
import { Preferences, usePreference } from "@ui-sdk/solid/preferences";
import type { ParentProps } from "solid-js";

export const theme = createColorScheme({ storage: createLocalStorage("braid.theme") });

export const singleKeyShortcuts = createPreference({
  values: ["on", "off"],
  defaultValue: "on",
  attribute: "data-single-key-shortcuts",
  storage: createLocalStorage("braid.single-key-shortcuts"),
});

const preferences = [theme, singleKeyShortcuts];

export function AppPreferences(props: ParentProps) {
  const scheme = usePreference(theme);
  return (
    <Preferences preferences={preferences}>
      <div class="b-app" data-theme={scheme().resolved}>{props.children}</div>
    </Preferences>
  );
}
