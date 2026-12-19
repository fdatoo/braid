import { Select as SdkSelect, SelectContent, SelectTrigger, SelectValue } from "@ui-sdk/solid/select";

type SelectOption = { value: string; label: string; disabled?: boolean };
type SelectProps = {
  label?: string;
  options: SelectOption[];
  name?: string;
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
  placeholder?: string;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function Select(props: SelectProps) {
  return (
    <SdkSelect
      items={props.options}
      name={props.name}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      placeholder={props.placeholder}
      disabled={props.disabled}
      readOnly={props.readOnly}
      required={props.required}
    >
      <SelectTrigger aria-label={props.label}>
        <SelectValue />
        {/* A direct SVG child suppresses the SDK's default trigger chevron. */}
        <svg
          data-slot="select-arrow"
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M5 6l3-3 3 3M5 10l3 3 3-3" />
        </svg>
      </SelectTrigger>
      <SelectContent />
    </SdkSelect>
  );
}
