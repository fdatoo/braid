import { createColorScheme, createLocalStorage } from "@ui-sdk/core";
import { Preferences, usePreference } from "@ui-sdk/solid/preferences";
import type { ParentProps } from "solid-js";
import { singleKeyShortcuts } from "../commands/preferences";

export const theme = createColorScheme({ storage: createLocalStorage("braid.theme") });

const preferences = [theme, singleKeyShortcuts];

export function AppPreferences(props: ParentProps) {
  const scheme = usePreference(theme);
  return (
    <Preferences preferences={preferences}>
      <div class="b-app" data-theme={scheme().resolved}>{props.children}</div>
    </Preferences>
  );
}
