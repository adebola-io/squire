import type { IconName } from "squire-ui";

const words = (list: string) => new Set(list.split(" "));

function iconMap(groups: Partial<Record<IconName, string>>): Record<string, IconName> {
  const map: Record<string, IconName> = {};
  for (const [icon, commands] of Object.entries(groups)) {
    for (const cmd of commands.split(" ")) map[cmd] = icon as IconName;
  }
  return map;
}

const CLI_ICONS = iconMap({
  rust: "cargo rustc rustup rustfmt clippy-driver",
  git: "git",
  python: "python python2 python3 py pip pip3 pytest uv uvx ruff mypy poetry pipenv",
  github: "gh",
  pnpm: "pnpm pnpx",
  npm: "npm npx",
  node: "node nodejs tsx ts-node tsc eslint oxlint oxfmt vitest jest vite",
  bun: "bun bunx",
  docker: "docker docker-compose podman",
  go: "go gofmt golangci-lint",
  cloudflare: "wrangler cloudflared",
  sqlite: "sqlite3 sqlite",
  mongodb: "mongosh mongo",
});

const STREAM_SHAPERS_LIST = "sed awk perl cut sort uniq tr jq yq paste";

/**
 * Native shell commands, which say what a step does rather than which tool it drives: reading,
 * finding and rewriting files, moving them about, and looking at the machine. Reusing icons Squire
 * already draws keeps the terminal mark for command lines that are pure plumbing.
 */
const NATIVE_ICONS = iconMap({
  file: `cat bat head tail less more nl wc file stat diff cmp base64 od hexdump strings ${STREAM_SHAPERS_LIST}`,
  folder: "ls tree pwd dirname basename realpath cd pushd popd",
  search: "grep egrep fgrep rg ag ack find fd locate which whereis",
  copy: "cp mv rsync ln install ditto tee",
  trash: "rm rmdir unlink shred",
  plus: "mkdir touch mktemp",
  padlock: "chmod chown chgrp umask sudo doas su",
  activity: "ps top htop kill pkill killall pgrep lsof jobs bg fg nice renice watch nohup timeout",
  server: "df du free mount umount lsblk uname uptime hostname sysctl",
  cloud: "curl wget nc netcat ssh sftp ping dig nslookup traceroute netstat ss ifconfig ip",
  message: "echo printf yes",
});

/**
 * Commands that only look at what another stage produced, including the plain viewers and the
 * stream filters. The interesting command is the one they read from, so they never outweigh it.
 */
const VIEWER_COMMANDS = words(
  "cat bat head tail less more nl wc file stat strings base64 od hexdump sort uniq cut tr jq yq tee",
);

/**
 * Commands that stage the work for something else: moving into a directory, clearing space,
 * setting a variable. They keep their icon when nothing else runs, but never outweigh the command
 * that does the real work.
 */
const STAGING_COMMANDS = words(
  "cd pushd popd pwd mkdir touch mktemp rm rmdir unlink shred cp mv ln install ditto tee chmod chown chgrp umask sudo doas su echo printf yes export unset source sleep",
);

/** Shell control keywords that may precede a command inside loops/conditionals. */
const CONTROL_KEYWORDS = words("if then else elif fi do done while until { } !");

/** Passive upstream producers in pipelines (e.g. `cat schema.sql | sqlite3 app.db`). */
const PIPE_PRODUCERS = words(
  "cat echo printf zcat gzcat bzcat xzcat head tail find ls curl wget jq sed awk grep rg cut tr sort uniq yes",
);

const DOCKER_LIGHT = words("ps images info version inspect");

/** Lightweight read-only/probe subcommands per tool, down-weighted against substantive work. */
const LIGHT_SUBCOMMANDS: Record<string, Set<string>> = {
  git: words("status rev-parse branch remote config describe show-ref ls-files diff log show tag"),
  docker: DOCKER_LIGHT,
  podman: DOCKER_LIGHT,
  cargo: words("metadata locate-project pkgid version"),
  gh: words("auth status version"),
  wrangler: words("whoami version"),
};

const PROBE_FLAGS = words("--version -V --help -h help version");
const SHELL_BINARIES = words("sh bash zsh dash");
const ENV_ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;

/**
 * Commands that read text and reshape it. Only a flag makes them write the result back, so the
 * pencil belongs to `sed -i` and not to `sed -n '723,860p'`.
 */
const STREAM_SHAPERS = words(STREAM_SHAPERS_LIST);
const IN_PLACE_FLAG = /^(-i|--in-place)/;

/**
 * Split a shell snippet on top-level separators matched by `matchSeparator`,
 * respecting quotes, escapes, optional `#` comments, and `(...)` / `$(...)` nesting.
 */
function splitShell(
  input: string,
  matchSeparator: (text: string, index: number) => number,
  stripComments: boolean,
): string[] {
  const parts: string[] = [];
  let start = 0;
  let quote: "'" | '"' | null = null;
  let escaped = false;
  let parenDepth = 0;

  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote !== null) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (stripComments && ch === "#" && (i === 0 || /\s/.test(input[i - 1]))) {
      const nl = input.indexOf("\n", i);
      parts.push(input.slice(start, i));
      if (nl === -1) return parts;
      i = nl;
      start = nl + 1;
      continue;
    }
    if (ch === "(") {
      parenDepth += 1;
      continue;
    }
    if (ch === ")" && parenDepth > 0) {
      parenDepth -= 1;
      continue;
    }
    if (parenDepth > 0) continue;

    const sepLen = matchSeparator(input, i);
    if (sepLen > 0) {
      parts.push(input.slice(start, i));
      i += sepLen - 1;
      start = i + 1;
    }
  }
  parts.push(input.slice(start));
  return parts;
}

const statementSep = (s: string, i: number) => {
  const ch = s[i];
  if (ch === "\n" || ch === ";") return 1;
  return (ch === "&" && s[i + 1] === "&") || (ch === "|" && s[i + 1] === "|") ? 2 : 0;
};

const pipelineSep = (s: string, i: number) => (s[i] === "|" ? (s[i + 1] === "&" ? 2 : 1) : 0);

/** Tokenize one pipeline stage, stripping redirections while preserving quoted tokens. */
function tokenizeStage(stage: string): string[] {
  const tokens: string[] = [];
  let current = "";
  let quote: "'" | '"' | null = null;
  let escaped = false;
  let parenDepth = 0;
  let skipNextToken = false;

  const flush = () => {
    if (current === "") return;
    if (skipNextToken) {
      skipNextToken = false;
    } else {
      tokens.push(current);
    }
    current = "";
  };

  for (let i = 0; i < stage.length; i++) {
    const ch = stage[i];
    if (escaped) {
      current += ch;
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote !== null) {
      if (ch === quote) quote = null;
      else current += ch;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (ch === "(") {
      if (current === "" && tokens.length === 0) continue;
      parenDepth += 1;
      current += ch;
      continue;
    }
    if (ch === ")") {
      if (parenDepth > 0) {
        parenDepth -= 1;
        current += ch;
      }
      continue;
    }
    if (parenDepth > 0) {
      current += ch;
      continue;
    }
    if (ch === "#" && current === "") break;
    if (ch === "<" || ch === ">") {
      if (/^\d*$/.test(current)) current = "";
      else flush();
      while (i + 1 < stage.length && (stage[i + 1] === ch || stage[i + 1] === "&")) i += 1;
      if (i + 1 < stage.length && !/\s/.test(stage[i + 1])) {
        while (i + 1 < stage.length && !/\s/.test(stage[i + 1])) i += 1;
      } else {
        skipNextToken = true;
      }
      continue;
    }
    if (/\s/.test(ch)) {
      flush();
      continue;
    }
    current += ch;
  }
  flush();
  return tokens;
}

interface WrapperSpec {
  valueFlags?: Set<string>;
  stopOnDoubleDash?: boolean;
  skipEnv?: boolean;
  skipPositional?: boolean;
  skipFlags?: boolean;
}

const SIMPLE_WRAPPER: WrapperSpec = { stopOnDoubleDash: true };
const NICE_WRAPPER: WrapperSpec = { valueFlags: words("-n -c") };

const WRAPPERS: Record<string, WrapperSpec> = {
  env: { valueFlags: words("-u -C -S"), stopOnDoubleDash: true, skipEnv: true },
  sudo: { valueFlags: words("-u -g -C -p"), stopOnDoubleDash: true },
  timeout: { valueFlags: words("-k -s"), stopOnDoubleDash: true, skipPositional: true },
  nice: NICE_WRAPPER,
  ionice: NICE_WRAPPER,
  stdbuf: { valueFlags: words("-i -o -e") },
  xargs: { valueFlags: words("-I -L -n -P -d -E -a"), stopOnDoubleDash: true },
  time: SIMPLE_WRAPPER,
  command: SIMPLE_WRAPPER,
  exec: SIMPLE_WRAPPER,
  nohup: SIMPLE_WRAPPER,
  corepack: { skipFlags: false },
};

interface UnwrappedCommand {
  executable: string;
  args: string[];
}

/** Advance past control keywords, env assignments, and transparent wrappers (`env`, `sudo`, `xargs`, etc.). */
function unwrapCommand(tokens: string[]): UnwrappedCommand | null {
  let index = 0;

  while (index < tokens.length) {
    const token = tokens[index];
    if (CONTROL_KEYWORDS.has(token) || ENV_ASSIGNMENT.test(token)) {
      index += 1;
      continue;
    }
    const name = normalizeExecutable(token);
    const wrapper = WRAPPERS[name];
    if (wrapper !== undefined) {
      index += 1;
      if (wrapper.skipFlags !== false) {
        while (index < tokens.length) {
          const arg = tokens[index];
          if (wrapper.stopOnDoubleDash && arg === "--") {
            index += 1;
            break;
          }
          if (wrapper.valueFlags?.has(arg)) {
            index += 2;
            continue;
          }
          if (arg.startsWith("-") || (wrapper.skipEnv && ENV_ASSIGNMENT.test(arg))) {
            index += 1;
            continue;
          }
          break;
        }
      }
      if (wrapper.skipPositional && index < tokens.length) index += 1;
      continue;
    }
    return { executable: name, args: tokens.slice(index + 1) };
  }

  return null;
}

/** Extract the inner script from `sh -c "..."`, `bash -lc "..."`, etc. */
function extractInlineShellScript(executable: string, args: string[]): string | null {
  if (!SHELL_BINARIES.has(executable)) return null;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--" || !arg.startsWith("-")) return null;
    if (/^-[a-zA-Z]*c$/.test(arg)) return args[i + 1] ?? null;
  }
  return null;
}

/** Extract the normalized executable basename from a command token. */
function normalizeExecutable(token: string): string {
  const slash = Math.max(token.lastIndexOf("/"), token.lastIndexOf("\\"));
  return (slash >= 0 ? token.slice(slash + 1) : token)
    .toLowerCase()
    .replace(/\.(?:exe|cmd|bat)$/, "");
}

function lookupCliIcon(executable: string): IconName | null {
  return (
    CLI_ICONS[executable] ?? (/^(?:python|pip)\d+(?:\.\d+)*$/.test(executable) ? "python" : null)
  );
}

/** Find the first non-flag subcommand token (skipping common global flags with values). */
function firstSubcommand(args: string[]): string | null {
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--") return args[i + 1]?.toLowerCase() ?? null;
    if (arg === "-C" || arg === "-c" || arg === "--git-dir" || arg === "--work-tree") {
      i += 1;
      continue;
    }
    if (!arg.startsWith("-")) return arg.toLowerCase();
  }
  return null;
}

/** Decide whether an invocation is a lightweight probe (`--version`, `git status`, etc.). */
function isLightInvocation(executable: string, args: string[]): boolean {
  if (args.length === 1 && (args[0] === "-v" || PROBE_FLAGS.has(args[0]))) return true;
  if (args.some((arg) => arg === "--version" || arg === "--help")) return true;
  const lightSubs = LIGHT_SUBCOMMANDS[executable];
  if (lightSubs === undefined) return false;
  const sub = firstSubcommand(args);
  return sub !== null && lightSubs.has(sub);
}

interface ScoreEntry {
  score: number;
  lastOrder: number;
}

interface OrderCounter {
  value: number;
}

function scoreCommand(
  command: string,
  scores: Map<IconName, ScoreEntry>,
  order: OrderCounter,
  depth: number,
) {
  if (depth > 3) return;
  for (const statement of splitShell(command, statementSep, true)) {
    const stages = splitShell(statement, pipelineSep, false);
    let previousExecutable: string | null = null;
    for (let stageIndex = 0; stageIndex < stages.length; stageIndex++) {
      const tokens = tokenizeStage(stages[stageIndex]);
      const unwrapped = tokens.length ? unwrapCommand(tokens) : null;
      if (unwrapped === null) continue;

      const inline = extractInlineShellScript(unwrapped.executable, unwrapped.args);
      if (inline !== null) {
        scoreCommand(inline, scores, order, depth + 1);
        previousExecutable = unwrapped.executable;
        continue;
      }

      const { executable, args } = unwrapped;
      const inPlace = STREAM_SHAPERS.has(executable) && args.some((arg) => IN_PLACE_FLAG.test(arg));
      const icon =
        lookupCliIcon(executable) ?? (inPlace ? "edit" : (NATIVE_ICONS[executable] ?? null));
      if (icon !== null) {
        const downstreamOfNonProducer =
          stageIndex > 0 && previousExecutable !== null && !PIPE_PRODUCERS.has(previousExecutable);
        const passive =
          STAGING_COMMANDS.has(executable) ||
          (VIEWER_COMMANDS.has(executable) && stageIndex > 0) ||
          downstreamOfNonProducer;
        const weight = passive ? 1 : isLightInvocation(executable, args) ? 2 : 3;
        order.value += 1;
        scores.set(icon, {
          score: (scores.get(icon)?.score ?? 0) + weight,
          lastOrder: order.value,
        });
      }
      previousExecutable = executable;
    }
  }
}

/**
 * Pick the most representative icon for a `shell` command: a tool's own mark where one exists
 * (`cargo`, `git`, `python`, `gh`, `pnpm`) and a plain one for a native command (`cat`, `grep`,
 * `sed`, `ls`). Staging statements like `cd`, `rm` and `echo` weigh less than the work they set up,
 * and a lightweight probe (`git status`, `--version`) weighs less than a substantive call.
 */
export function shellCommandIcon(command: string | null | undefined): IconName {
  if (!command) return "shell";
  const scores = new Map<IconName, ScoreEntry>();
  scoreCommand(command, scores, { value: 0 }, 0);
  let best: IconName = "shell";
  let bestScore = 0;
  let bestOrder = -1;
  for (const [icon, entry] of scores) {
    if (entry.score > bestScore || (entry.score === bestScore && entry.lastOrder > bestOrder)) {
      best = icon;
      bestScore = entry.score;
      bestOrder = entry.lastOrder;
    }
  }
  return best;
}

/**
 * Index of the first top-level `&&`, or -1 when a different statement boundary (`;`, `|`, `||`,
 * newline) or the end of the command comes first. Quotes, escapes and `(...)` nesting are skipped,
 * so a path like `cd "a && b"` never counts as a separator.
 */
function leadingAndAnd(command: string, from: number): number {
  let quote: "'" | '"' | null = null;
  let escaped = false;
  let parenDepth = 0;
  for (let i = from; i < command.length; i++) {
    const ch = command[i];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote !== null) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (ch === "(") {
      parenDepth += 1;
      continue;
    }
    if (ch === ")") {
      if (parenDepth > 0) parenDepth -= 1;
      continue;
    }
    if (parenDepth > 0) continue;
    if (ch === "&" && command[i + 1] === "&") return i;
    if (ch === ";" || ch === "\n" || ch === "|") return -1;
  }
  return -1;
}

/** A statement that only changes directory, with no flags worth reading. */
function isDirectoryJump(statement: string): boolean {
  const tokens = tokenizeStage(statement);
  return tokens[0] === "cd";
}

/**
 * One-line preview of a `shell` command for a tool step: whitespace collapsed, and a leading run of
 * `cd … &&` statements dropped and replaced by a leading ellipsis, since the directory a command
 * runs in is noise beside the work it does (`cd ~/repo && cargo test` reads as `… cargo test`).
 * The full command stays in the tooltip.
 */
export function shellCommandPreview(command: string | null | undefined): string {
  if (!command) return "";
  let start = 0;
  let stripped = -1;
  for (let and = leadingAndAnd(command, start); and >= 0; and = leadingAndAnd(command, start)) {
    if (!isDirectoryJump(command.slice(start, and))) break;
    start = and + 2;
    stripped = start;
  }
  const remainder = stripped >= 0 ? command.slice(stripped) : command;
  // A command that was nothing but directory jumps keeps its own text.
  if (!remainder.trim()) return singleLine(command);
  return stripped >= 0 ? `… ${singleLine(remainder)}` : singleLine(remainder);
}

function singleLine(command: string): string {
  return command.replace(/\s+/g, " ").trim();
}
