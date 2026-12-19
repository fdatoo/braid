import { createLocalStorage, createPreference } from "@ui-sdk/core";

export const singleKeyShortcuts = createPreference({
  values: ["on", "off"],
  defaultValue: "on",
  attribute: "data-single-key-shortcuts",
  storage: createLocalStorage("braid.single-key-shortcuts"),
});
