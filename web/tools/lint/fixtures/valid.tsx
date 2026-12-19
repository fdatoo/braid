import { Button } from "@ui-sdk/solid/button";

// node.innerHTML = content; eval(source); new Function(source);
node.textContent = content;
writer.write(content);
const { write } = writer;
const caption = "Issue #abc";
const layout = { classList: { sidebar: true } };
const colors = ["#123", "var(--b-text)"];
const button = document.querySelector('[data-slot="button"] .label');
const classes = button?.classList;
classes?.toggle("truncate");
button?.classList.toggle("truncate");
button?.setAttribute("class", "label");
if (button) button.className = "label";
const evaluator = { eval: (text: string) => text };
const renderText = evaluator.eval;
node.title = "Issue #456";
node.style.setProperty("--b-local", "var(--b-text)");
<section {...layout} title="Issue #123" aria-label={caption}>
  <a href="#abc">Documentation about innerHTML</a>
  <a href={`#abcdef`}>Jump to a fragment</a>
  <span title="The docs show rgb(0 0 0)">{caption}</span>
  <svg fill="url(#abc)" stroke="var(--b-text)" />
  <span style={{ color: normalizeColor(colors[1]) }}>{renderText(caption)}</span>
  <Button data-pending={pending} style={{ color: "var(--b-text)" }} />
  <button data-slot="button" data-pressed={pressed}>Toggle</button>
</section>;

function Action(layout: { "data-pending": boolean }) {
  return <Button {...layout} ref={(part) => part.setAttribute("data-busy", "true")} />;
}
