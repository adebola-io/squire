import {
  createCssVariablesTheme,
  createHighlighterCore,
  type HighlighterCore,
  type LanguageRegistration,
} from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";

type LanguageModule = Promise<{ default: LanguageRegistration[] }>;

/**
 * Curated lazy-loaded grammars so the bundle only embeds common code languages
 * instead of every Shiki grammar and theme.
 */
const LANGUAGE_LOADERS: Record<string, () => LanguageModule> = {
  bash: () => import("shiki/langs/bash.mjs"),
  bat: () => import("shiki/langs/bat.mjs"),
  c: () => import("shiki/langs/c.mjs"),
  cpp: () => import("shiki/langs/cpp.mjs"),
  csharp: () => import("shiki/langs/csharp.mjs"),
  css: () => import("shiki/langs/css.mjs"),
  csv: () => import("shiki/langs/csv.mjs"),
  dart: () => import("shiki/langs/dart.mjs"),
  diff: () => import("shiki/langs/diff.mjs"),
  docker: () => import("shiki/langs/docker.mjs"),
  dotenv: () => import("shiki/langs/dotenv.mjs"),
  elixir: () => import("shiki/langs/elixir.mjs"),
  erlang: () => import("shiki/langs/erlang.mjs"),
  fsharp: () => import("shiki/langs/fsharp.mjs"),
  go: () => import("shiki/langs/go.mjs"),
  graphql: () => import("shiki/langs/graphql.mjs"),
  groovy: () => import("shiki/langs/groovy.mjs"),
  haskell: () => import("shiki/langs/haskell.mjs"),
  hcl: () => import("shiki/langs/hcl.mjs"),
  html: () => import("shiki/langs/html.mjs"),
  http: () => import("shiki/langs/http.mjs"),
  ini: () => import("shiki/langs/ini.mjs"),
  java: () => import("shiki/langs/java.mjs"),
  javascript: () => import("shiki/langs/javascript.mjs"),
  json: () => import("shiki/langs/json.mjs"),
  jsonc: () => import("shiki/langs/jsonc.mjs"),
  jsx: () => import("shiki/langs/jsx.mjs"),
  julia: () => import("shiki/langs/julia.mjs"),
  kotlin: () => import("shiki/langs/kotlin.mjs"),
  lua: () => import("shiki/langs/lua.mjs"),
  make: () => import("shiki/langs/make.mjs"),
  markdown: () => import("shiki/langs/markdown.mjs"),
  mdx: () => import("shiki/langs/mdx.mjs"),
  nginx: () => import("shiki/langs/nginx.mjs"),
  nix: () => import("shiki/langs/nix.mjs"),
  ocaml: () => import("shiki/langs/ocaml.mjs"),
  perl: () => import("shiki/langs/perl.mjs"),
  php: () => import("shiki/langs/php.mjs"),
  powershell: () => import("shiki/langs/powershell.mjs"),
  prisma: () => import("shiki/langs/prisma.mjs"),
  proto: () => import("shiki/langs/proto.mjs"),
  python: () => import("shiki/langs/python.mjs"),
  r: () => import("shiki/langs/r.mjs"),
  ruby: () => import("shiki/langs/ruby.mjs"),
  rust: () => import("shiki/langs/rust.mjs"),
  scala: () => import("shiki/langs/scala.mjs"),
  scss: () => import("shiki/langs/scss.mjs"),
  shellsession: () => import("shiki/langs/shellsession.mjs"),
  solidity: () => import("shiki/langs/solidity.mjs"),
  sql: () => import("shiki/langs/sql.mjs"),
  svelte: () => import("shiki/langs/svelte.mjs"),
  swift: () => import("shiki/langs/swift.mjs"),
  toml: () => import("shiki/langs/toml.mjs"),
  tsx: () => import("shiki/langs/tsx.mjs"),
  typescript: () => import("shiki/langs/typescript.mjs"),
  vue: () => import("shiki/langs/vue.mjs"),
  xml: () => import("shiki/langs/xml.mjs"),
  yaml: () => import("shiki/langs/yaml.mjs"),
  zig: () => import("shiki/langs/zig.mjs"),
};

function aliasMap(groups: Record<string, string>): Record<string, string> {
  const map: Record<string, string> = {};
  for (const [lang, aliases] of Object.entries(groups)) {
    for (const alias of aliases.split(" ")) map[alias] = lang;
  }
  return map;
}

const LANGUAGE_ALIASES = aliasMap({
  bash: "sh shell shellscript zsh",
  bat: "batch cmd",
  c: "h",
  cpp: "c++ cc cxx hpp",
  csharp: "c# cs",
  diff: "patch",
  docker: "dockerfile",
  dotenv: "env",
  elixir: "ex exs",
  erlang: "erl",
  fsharp: "f# fs",
  graphql: "gql",
  haskell: "hs",
  hcl: "terraform tf",
  ini: "cfg conf properties",
  javascript: "cjs js mjs",
  julia: "jl",
  kotlin: "kt kts",
  make: "makefile",
  markdown: "md",
  ocaml: "ml",
  perl: "pl",
  powershell: "ps ps1 psd1 psm1 pwsh",
  proto: "protobuf",
  python: "py",
  ruby: "rb",
  rust: "rs",
  shellsession: "console",
  solidity: "sol",
  typescript: "cts mts ts",
  yaml: "yml",
});

const MAX_CODE_LENGTH = 40_000;

/**
 * Map supported TextMate token roles to stylesheet colors. Leave unsupported scopes unstyled
 * instead of referencing undefined theme variables.
 */
const STYLES = new Set(
  "comment string string-expression number type operator constant keyword parameter function punctuation link inserted deleted changed".split(
    " ",
  ),
);

const ESCAPES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (character) => ESCAPES[character]);
}

/** Split preview lines without counting a trailing newline as an extra empty row. */
export function toLines(source: string): string[] {
  if (source === "") return [];
  const lines = source.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

/**
 * Infer the language from the filename before examining content. Return an empty string when
 * unknown.
 */
export function languageForPath(path: string): string {
  const name = path.split(/[\\/]/).pop()?.toLowerCase() ?? "";
  if (name === "dockerfile") return "docker";
  if (name === "makefile") return "make";
  if (name === ".env" || name.startsWith(".env.")) return "dotenv";
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return "";
  const ext = name.slice(dot + 1);
  if (ext === "txt") return "text";
  if (ext === "ps") return "";
  return resolveLanguage(ext) ?? "";
}

// Lazily initialize Shiki with the pure-JS regex engine on the first code block so
// startup never allocates Oniguruma WASM or parses grammars before code is rendered.
let highlighterReady: Promise<HighlighterCore> | null = null;

function getHighlighter(): Promise<HighlighterCore> {
  if (highlighterReady === null) {
    highlighterReady = createHighlighterCore({
      themes: [
        createCssVariablesTheme({
          name: "squire",
          variablePrefix: "--squire-code-",
          fontStyle: false,
        }),
      ],
      langs: [],
      engine: createJavaScriptRegexEngine({ forgiving: true }),
    });
    // Let callers fall back to plain text if initialization fails.
    highlighterReady.catch(() => {
      highlighterReady = null;
    });
  }
  return highlighterReady;
}

/**
 * Serialize grammar loading to avoid concurrent registry writes and incomplete tokenization.
 */
let languageQueue: Promise<void> = Promise.resolve();

function resolveLanguage(name: string): string | null {
  if (Object.hasOwn(LANGUAGE_LOADERS, name)) return name;
  const aliased = Object.hasOwn(LANGUAGE_ALIASES, name) ? LANGUAGE_ALIASES[name] : undefined;
  return aliased !== undefined && Object.hasOwn(LANGUAGE_LOADERS, aliased) ? aliased : null;
}

function ensureLanguage(highlighter: HighlighterCore, language: string): Promise<void> {
  const load = languageQueue.then(async () => {
    if (highlighter.getLoadedLanguages().includes(language)) return;
    const loader = LANGUAGE_LOADERS[language];
    if (!loader) return;
    const mod = await loader();
    await highlighter.loadLanguage(mod.default);
  });
  languageQueue = load.catch(() => undefined);
  return load;
}

function guessLanguage(source: string): string {
  const value = source.trimStart();
  if (/^[{[]/.test(value)) {
    try {
      JSON.parse(value);
      return "json";
    } catch {
      // This can be source code rather than JSON.
    }
  }
  if (/^(?:export\s+)?(?:interface|type|enum)\s+\w+|^import\s+type\b/m.test(value))
    return "typescript";
  if (/^(?:import |export |const |let |var |function |class )/m.test(value)) return "javascript";
  if (/^(?:def |from \w+ import |#!.*python)/m.test(value)) return "python";
  if (/^(?:#!.*(?:ba|z|)sh|\$ )/m.test(value)) return "bash";
  if (/^(?:SELECT |INSERT |UPDATE |DELETE |CREATE TABLE )/im.test(value)) return "sql";
  return "";
}

interface SourceToken {
  content: string;
  color?: string;
}

/**
 * Return tokens per line, or null for oversized content, unknown languages, or an unavailable
 * highlighter.
 */
async function tokenize(source: string, language: string): Promise<SourceToken[][] | null> {
  if (!source.trim() || source.length > MAX_CODE_LENGTH) return null;

  const chosen = (language.trim().toLowerCase() || guessLanguage(source)).replace(/^language-/, "");
  if (!chosen || chosen === "text" || chosen === "plaintext") return null;

  try {
    const selected = resolveLanguage(chosen);
    if (selected === null) return null;
    const highlighter = await getHighlighter();
    await ensureLanguage(highlighter, selected);
    const { tokens } = highlighter.codeToTokens(source, { lang: selected, theme: "squire" });
    return tokens;
  } catch {
    return null;
  }
}

/** Changed character range within one line. */
export interface LineChange {
  start: number;
  end: number;
}

interface Piece {
  text: string;
  changed: boolean;
}

/** Split tokens at changed-range boundaries. */
function splitAtChanges(text: string, offset: number, changes: LineChange[]): Piece[] {
  if (changes.length === 0) return [{ text, changed: false }];

  const end = offset + text.length;
  const bounds = new Set<number>([offset, end]);
  for (const change of changes) {
    if (change.start > offset && change.start < end) bounds.add(change.start);
    if (change.end > offset && change.end < end) bounds.add(change.end);
  }

  const stops = [...bounds].sort((a, b) => a - b);
  const pieces: Piece[] = [];
  for (let index = 0; index < stops.length - 1; index += 1) {
    const start = stops[index];
    const stop = stops[index + 1];
    pieces.push({
      text: text.slice(start - offset, stop - offset),
      changed: changes.some((change) => change.start < stop && change.end > start),
    });
  }
  return pieces;
}

/** One syntax-classified text span within a highlighted line. */
export interface CodeSpan {
  text: string;
  syntax?: string;
  changed?: boolean;
}

export type CodeLineTokens = CodeSpan[];

export interface HighlightedTokenLines {
  /** Structured syntax tokens for each source line. */
  lines: CodeLineTokens[];
  /** Whether highlighting fell back to plain unhighlighted lines. */
  plain: boolean;
}

function tokenizePlainLine(text: string, changes: LineChange[]): CodeLineTokens {
  return splitAtChanges(text, 0, changes).map((piece) =>
    piece.changed ? { text: piece.text, changed: true } : { text: piece.text },
  );
}

function tokenizeLine(tokens: SourceToken[], changes: LineChange[]): CodeLineTokens {
  const spans: CodeLineTokens = [];
  let offset = 0;

  for (const token of tokens) {
    const role = /--squire-code-token-([a-z-]+)/.exec(token.color ?? "")?.[1];
    const syntax = role && STYLES.has(role) ? role : undefined;
    for (const piece of splitAtChanges(token.content, offset, changes)) {
      const span: CodeSpan = { text: piece.text };
      if (syntax) span.syntax = syntax;
      if (piece.changed) span.changed = true;
      spans.push(span);
    }
    offset += token.content.length;
  }

  return spans;
}

function spansToHtml(spans: CodeLineTokens): string {
  return spans
    .map((span) => {
      const contents = escapeHtml(span.text);
      const text = span.changed ? `<span data-change>${contents}</span>` : contents;
      return span.syntax ? `<span data-syntax="${span.syntax}">${text}</span>` : text;
    })
    .join("");
}

/**
 * Tokenize source into lines of syntax-classified spans without HTML serialization.
 */
export async function highlightCodeTokens(
  source: string,
  language = "",
): Promise<CodeLineTokens[]> {
  const fallback = (): CodeLineTokens[] => source.split("\n").map((line) => [{ text: line }]);
  const tokens = await tokenize(source, language);
  if (!tokens) return fallback();

  const contents = tokens.map((line) => line.map((token) => token.content).join("")).join("\n");
  // Preserve exact source text, including trailing newlines, for copying.
  if (contents !== source) return fallback();

  return tokens.map((line) => tokenizeLine(line, []));
}

/**
 * Escape source and attach fixed `data-syntax` token roles. Do not emit model-controlled CSS.
 */
export async function highlightCode(source: string, language = ""): Promise<string> {
  const lines = await highlightCodeTokens(source, language);
  return lines.map(spansToHtml).join("\n");
}

/**
 * Highlight lines into structured spans for diff and numbered previews. Preserves alignment with
 * `toLines(source)` and falls back to plain spans if token text or line counts differ.
 */
export async function highlightLineTokens(
  source: string,
  language = "",
  changes: LineChange[][] = [],
): Promise<HighlightedTokenLines> {
  if (source === "") return { lines: [], plain: false };
  const lines = toLines(source);
  const plain: HighlightedTokenLines = {
    lines: lines.map((line, index) => tokenizePlainLine(line, changes[index] ?? [])),
    plain: true,
  };

  const tokens = await tokenize(source, language);
  if (!tokens) return plain;

  // Discard Shiki's synthetic final line from the preview.
  const shown =
    tokens.length === lines.length + 1 && tokens[tokens.length - 1].length === 0
      ? tokens.slice(0, -1)
      : tokens;
  if (shown.length !== lines.length) return plain;

  const texts = shown.map((line) => line.map((token) => token.content).join(""));
  if (texts.some((text, index) => text !== lines[index])) return plain;

  return {
    lines: shown.map((line, index) => tokenizeLine(line, changes[index] ?? [])),
    plain: false,
  };
}
