import type { JSX } from "@solidjs/web";
import {
  TokenInput as SdkTokenInput,
  TokenInputEditor,
  TokenInputToken,
  TokenInputTokenRemove,
  type Token,
  type TokenCodec,
  type TokenInputValue,
} from "@ui-sdk/solid/token-input";
import { omit } from "solid-js";
import { ControlIcon } from "./control-icon";

export type { Token, TokenCodec, TokenInputValue };

type TokenInputProps = {
  label?: string;
  name?: string;
  value?: TokenInputValue;
  defaultValue?: TokenInputValue;
  onValueChange?: (value: TokenInputValue) => void;
  onSubmit?: (value: TokenInputValue) => void;
  placeholder?: string;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
  codec?: TokenCodec;
  mono?: boolean;
  tokenIcon?: (token: Token) => JSX.Element;
};

export function TokenInput(props: TokenInputProps) {
  return (
    <div data-slot="token-input">
      <SdkTokenInput
        name={props.name}
        value={props.value}
        defaultValue={props.defaultValue}
        onValueChange={props.onValueChange}
        onSubmit={props.onSubmit}
        disabled={props.disabled}
        readOnly={props.readOnly}
        required={props.required}
        codec={props.codec}
        tokenDeletion="select"
        renderToken={(token) => (
          <TokenInputToken>
            {props.tokenIcon?.(token)}
            <span class={props.mono ? "b-mono" : undefined}>{token.label}</span>
            <TokenInputTokenRemove><ControlIcon name="remove" /></TokenInputTokenRemove>
          </TokenInputToken>
        )}
      >
        <TokenInputEditor
          aria-label={props.label}
          placeholder={props.placeholder}
          style={{ "min-height": "0", height: "auto" }}
          // The static app has no SSR to hydrate. Let the core mount its
          // text and tokens as DOM nodes rather than assigning static HTML.
          render={(editor) => <div {...omit(editor, "innerHTML")} />}
        />
      </SdkTokenInput>
    </div>
  );
}
