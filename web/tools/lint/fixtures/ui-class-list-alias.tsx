import { Button } from "@ui-sdk/solid/button";

<Button ref={(el) => {
  const classes = el.classList;
  classes.toggle("pending", pending);
}} />;
