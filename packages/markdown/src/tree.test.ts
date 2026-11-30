// The shapes the app's tree renderer relies on, checked on the parsed tree rather than markup.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  descendants,
  elementChildren,
  getAttribute,
  hasAttribute,
  parseHtml,
  type HtmlFragment,
} from "./htmlTree";
import { sanitizeRichHtmlTree } from "./richHTML";
import { md } from "./syntax";

function render(source: string, interactive: boolean): HtmlFragment {
  const env = { interactive };
  const html = md.renderer.render(md.parse(source, env), md.options, env);
  return interactive ? sanitizeRichHtmlTree(html) : parseHtml(html);
}

function codeBlock(tree: HtmlFragment) {
  const block = descendants(tree).find((element) => hasAttribute(element, "data-code-block"));
  assert.ok(block, "a code block");
  return block;
}

for (const interactive of [true, false]) {
  test(`a fence is a code block holding only its <pre> (interactive: ${interactive})`, () => {
    const block = codeBlock(render("```ts\nconst a = 1;\n```", interactive));
    assert.equal(getAttribute(block, "data-code-language"), "ts");
    assert.deepEqual(
      elementChildren(block).map((element) => element.tagName),
      ["pre"],
    );
  });
}

test("a fence without a language has no language attribute", () => {
  const block = codeBlock(render("```\nplain\n```", true));
  assert.equal(getAttribute(block, "data-code-language"), null);
});

test("reply HTML cannot forge copy controls", () => {
  const tree = render('<button data-copy-code data-done="">x</button>', true);
  const button = descendants(tree).find((element) => element.tagName === "button");
  assert.ok(button);
  assert.equal(hasAttribute(button, "data-copy-code"), false);
  assert.equal(hasAttribute(button, "data-done"), false);
});

test("the sanitizer selects the first tab that has a panel", () => {
  const tree = render(
    '<div class="ui-tabs"><button data-tab="none">0</button><button data-tab="a">A</button>' +
      '<button data-tab="b">B</button><div data-panel="a">a</div><div data-panel="b">b</div></div>',
    true,
  );
  const selected = descendants(tree)
    .filter((element) => getAttribute(element, "aria-selected") === "true")
    .map((element) => getAttribute(element, "data-tab"));
  assert.deepEqual(selected, ["a"]);
  const hidden = descendants(tree)
    .filter((element) => hasAttribute(element, "data-panel"))
    .map((element) => [getAttribute(element, "data-panel"), hasAttribute(element, "hidden")]);
  assert.deepEqual(hidden, [
    ["a", false],
    ["b", true],
  ]);
});

test("badges support error tone, danger alias, compact size, and render inside tables", () => {
  const tree = render(
    '| Check | Result |\n| --- | --- |\n| Auth | <Badge tone="success" size="sm">Pass</Badge> |\n| Billing | <Badge tone="danger">Fail</Badge> |',
    true,
  );
  const badges = descendants(tree).filter(
    (el) => getAttribute(el, "class") === "ui-component-badge",
  );
  assert.equal(badges.length, 2);
  assert.equal(getAttribute(badges[0], "data-ui-tone"), "success");
  assert.equal(getAttribute(badges[0], "data-ui-size"), "sm");
  assert.equal(getAttribute(badges[1], "data-ui-tone"), "error");
});

test("Text component supports semantic and palette tones inline", () => {
  const tree = render(
    'Status is <Text tone="error">blocked</Text> and <Text tone="teal">queued</Text>.',
    true,
  );
  const tones = descendants(tree)
    .filter((el) => getAttribute(el, "class") === "ui-text")
    .map((el) => getAttribute(el, "data-ui-tone"));
  assert.deepEqual(tones, ["error", "teal"]);
});

test("Callout resolves tone, title icon, and body", () => {
  const tree = render(
    '<Callout tone="warning" title="Rate limit"><p>Retry after 60 seconds.</p></Callout>',
    true,
  );
  const callout = descendants(tree).find((el) => getAttribute(el, "class") === "ui-callout");
  assert.ok(callout);
  assert.equal(getAttribute(callout, "data-ui-tone"), "warning");
  const icon = descendants(callout).find((el) => getAttribute(el, "data-icon") === "warning");
  assert.ok(icon);
  assert.ok(descendants(icon).some((el) => el.tagName === "svg"));
});

test("Stat resolves self-closing attributes and tone", () => {
  const tree = render(
    '<Grid columns="2" gap="2"><Stat value="94%" label="Pass rate" detail="+4% vs last week" tone="success" /><Stat value="3" label="Failures" tone="error" /></Grid>',
    true,
  );
  const stats = descendants(tree).filter((el) => getAttribute(el, "class") === "ui-stat");
  assert.equal(stats.length, 2);
  assert.equal(getAttribute(stats[0], "data-ui-tone"), "success");
  assert.equal(getAttribute(stats[1], "data-ui-tone"), "error");
});

test("Progress clamps values, sets safe fill width, and drops invalid values", () => {
  const tree = render(
    '<Progress value="150" max="100" label="Rollout" tone="info" /><Progress value="nope" label="Bad" />',
    true,
  );
  const bars = descendants(tree).filter((el) => getAttribute(el, "class") === "ui-progress");
  assert.equal(bars.length, 1);
  assert.equal(getAttribute(bars[0], "aria-valuenow"), "100");
  assert.equal(getAttribute(bars[0], "aria-valuemax"), "100");
  const fill = descendants(bars[0]).find((el) => getAttribute(el, "class") === "ui-progress-fill");
  assert.ok(fill);
  assert.equal(getAttribute(fill, "style"), "width: 100%;");
});

test("new developer icons resolve into inline SVGs", () => {
  const tree = render('<Icon name="git-pull-request" /> <Icon name="x-circle" />', true);
  const icons = descendants(tree).filter((el) => hasAttribute(el, "data-icon"));
  assert.equal(icons.length, 2);
  assert.ok(icons.every((icon) => descendants(icon).some((el) => el.tagName === "svg")));
});
