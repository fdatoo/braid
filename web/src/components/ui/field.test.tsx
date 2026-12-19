import { createSignal, flush } from "solid-js";
import { expect, test } from "vitest";
import { renderInDom } from "../../test/render";
import { Field } from "./field";
import { Input, InputGroup } from "./input";
import { Textarea } from "./textarea";

test("Field associates its label and feedback and tracks focus and errors", () => {
  const [error, setError] = createSignal<string>();
  const container = renderInDom(() => (
    <Field label="Repository name" name="name" description="Also the clone path." error={error()}>
      <Input />
    </Field>
  ));
  const field = container.querySelector('[data-slot="field"]')!;
  const input = field.querySelector<HTMLInputElement>('input[data-slot="input"]')!;
  const label = field.querySelector<HTMLLabelElement>('label[data-slot="field-label"]')!;
  const description = field.querySelector('[data-slot="field-description"]')!;
  expect(label.htmlFor).toBe(input.id);
  expect(input.name).toBe("name");
  expect(input.getAttribute("aria-describedby")).toBe(description.id);
  input.focus();
  flush();
  expect(field.hasAttribute("data-focused")).toBe(true);
  setError("This name already exists.");
  flush();
  const feedback = field.querySelector('[data-slot="field-error"]')!;
  expect(field.hasAttribute("data-invalid")).toBe(true);
  expect(input.getAttribute("aria-invalid")).toBe("true");
  expect(input.getAttribute("aria-describedby")?.split(" ")).toContain(feedback.id);
});

test("Input and InputGroup keep their slots and native readonly and disabled semantics", () => {
  const container = renderInDom(() => (
    <>
      <Field label="Search">
        <InputGroup start={<span aria-hidden="true">⌕</span>} end={<kbd>/</kbd>}>
          <Input type="search" placeholder="Filter by title" />
        </InputGroup>
      </Field>
      <Field label="Clone URL"><Input readOnly defaultValue="git@braid.local:braid" /></Field>
      <Field label="Disabled" disabled><Input /></Field>
    </>
  ));
  const group = container.querySelector('[data-slot="input-group"]')!;
  expect(group.querySelector(':scope > input[data-slot="input"]')?.getAttribute("type")).toBe("search");
  expect(group.querySelector("kbd")?.textContent).toBe("/");
  const readOnly = container.querySelector<HTMLInputElement>('input[data-slot="input"][data-readonly]')!;
  expect(readOnly.readOnly).toBe(true);
  expect(readOnly.disabled).toBe(false);
  expect(container.querySelector<HTMLInputElement>('[data-slot="field"][data-disabled] input[data-slot="input"]')?.disabled).toBe(true);
});

test("Textarea renders its native control with Field validation", () => {
  const container = renderInDom(() => (
    <Field label="Description" error="Required">
      <Textarea defaultValue="A summary" rows={3} />
    </Field>
  ));
  const textarea = container.querySelector<HTMLTextAreaElement>('textarea[data-slot="textarea"]')!;
  expect(textarea.value).toBe("A summary");
  expect(textarea.rows).toBe(3);
  expect(textarea.getAttribute("aria-invalid")).toBe("true");
});
