import { Button } from "@ui-sdk/solid/button";

const buttonProps = { classList: { pending } };
const props = { ...buttonProps, disabled: pending };
<Button {...props} />;
