import { Button } from "@ui-sdk/solid/button";

let el: HTMLButtonElement;
function update() {
  el.className = pending ? "pending" : "";
}
<Button ref={el} onClick={update} />;
