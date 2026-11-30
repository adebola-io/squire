import { For, If } from "retend";
import { FadeScroll, Icon } from "squire-ui";

import { asRecord, pluralize } from "@/utils/misc";

import { FilePreview } from "./FilePreview";
import { buildFilePreview, type FilePreviewModel } from "./previewRows";
import { ToolValue } from "./ToolValue";

import classes from "./FileToolDetails.module.css";

type Data = Record<string, unknown>;

const TOOL_TITLES = {
  edit_files: ["Edits requested", "Changes applied"],
  write_files: ["Writes requested", "Files written"],
  read_files: ["Files read", "Files read"],
  delete: ["Deletions requested", "Paths deleted"],
  search_files: ["Matching files", "Matching files"],
  search_file_contents: ["Content matches", "Content matches"],
  get_file_tree: ["File tree", "File tree"],
} as const;

export type FileToolKind = keyof typeof TOOL_TITLES;
export type FileToolStatus =
  | "pending"
  | "running"
  | "completed"
  | "error"
  | "skipped"
  | "interrupted"
  | "cancelled"
  | "rejected";

interface FileRow {
  path: string;
  detail: string;
  before?: string;
  after?: string;
  content?: string;
  startLine?: number;
  failure?: string;
}

interface PreparedFileRow extends FileRow {
  /** Precomputed file preview for this tool call. */
  preview: FilePreviewModel | null;
}

interface FileToolDetailsProps {
  kind: FileToolKind;
  args: unknown;
  output: unknown;
  status: FileToolStatus;
  error?: string | null;
}

/** File-tool display data derived from the call. */
export type FileToolModel = ReturnType<typeof fileToolModel>;

/** File-tool model with prepared preview rows. */
export type PreparedFileToolDetails = Omit<FileToolModel, "rows"> & { rows: PreparedFileRow[] };

export function fileToolKind(name: string): FileToolKind | null {
  return (
    (Object.keys(TOOL_TITLES) as FileToolKind[]).find(
      (kind) => name === kind || name.endsWith(`.${kind}`) || name.endsWith(`__${kind}`),
    ) ?? null
  );
}

function records(value: unknown): Data[] {
  return Array.isArray(value)
    ? value.map(asRecord).filter((item): item is Data => item !== null)
    : [];
}

function string(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function stripLineNumberPrefixes(
  content: string,
  startLine: number,
  hasTotalLines: boolean,
): string {
  if (!content) return content;
  const lines = content.split("\n");
  if (!lines[0].startsWith(`${startLine}\t`)) return content;
  const secondLine = lines[1];
  const confirmed =
    hasTotalLines ||
    secondLine === undefined ||
    secondLine.startsWith(`${startLine + 1}\t`) ||
    secondLine.startsWith("[");
  if (!confirmed) return content;
  return lines
    .map((line, index) => {
      const prefix = `${startLine + index}\t`;
      return line.startsWith(prefix) ? line.slice(prefix.length) : line;
    })
    .join("\n");
}

function readDetail(start?: number, end?: number, totalLines?: number): string {
  if (start === undefined && end === undefined) {
    return totalLines === undefined ? "File content" : pluralize(totalLines, "line", "lines");
  }
  const range = `Lines ${start ?? 1}${end === undefined ? "" : `–${end}`}`;
  return totalLines === undefined ? range : `${range} of ${totalLines}`;
}

function rowForRead(request: Data, file?: Data, error?: Data): FileRow {
  const start = typeof request.start === "number" ? request.start : undefined;
  const end = typeof request.end === "number" ? request.end : undefined;
  const totalLines = typeof file?.total_lines === "number" ? file.total_lines : undefined;
  const startLine = start && Number.isInteger(start) && start > 0 ? start : 1;
  const rawContent = file && typeof file.content === "string" ? file.content : undefined;
  return {
    path: string(request.path),
    detail: readDetail(start, end, totalLines),
    content:
      rawContent === undefined
        ? undefined
        : stripLineNumberPrefixes(rawContent, startLine, totalLines !== undefined),
    startLine,
    failure: error ? string(error.message) || "File read failed" : undefined,
  };
}

function readRows(requests: Data[], data: Data | null): FileRow[] {
  const key = (file: Data) => JSON.stringify([file.path, file.start ?? null, file.end ?? null]);
  type Group = { items: Data[]; next: number };
  const groupBy = (items: Data[], identify: (item: Data) => string) => {
    const groups = new Map<string, Group>();
    for (const item of items) {
      const id = identify(item);
      let group = groups.get(id);
      if (!group) {
        group = { items: [], next: 0 };
        groups.set(id, group);
      }
      group.items.push(item);
    }
    return (id: string) => {
      const group = groups.get(id);
      return group?.items[group.next++];
    };
  };
  const success = groupBy(records(data?.files), key);
  const failure = groupBy(records(data?.errors), (item) => string(item.path));

  return requests.map((request) => {
    const file = success(key(request));
    return rowForRead(request, file, file ? undefined : failure(string(request.path)));
  });
}

function rowsFor(kind: FileToolKind, args: Data, data: Data | null): FileRow[] {
  switch (kind) {
    case "edit_files":
      return records(args.edits).map((edit) => ({
        path: string(edit.path),
        detail: "Replace text",
        before: string(edit.find),
        after: string(edit.replace),
      }));
    case "read_files":
      return readRows(records(args.files), data);
    case "write_files":
      return records(args.files).map((file) => {
        const content = string(file.content);
        const count = content === "" ? 0 : content.split("\n").length;
        return {
          path: string(file.path),
          detail: pluralize(count, "line", "lines"),
          content,
        };
      });
    case "delete":
      return (Array.isArray(args.paths) ? args.paths : [])
        .filter((path): path is string => typeof path === "string")
        .map((path) => ({
          path,
          detail: "Delete",
        }));
    default:
      return [];
  }
}

interface FileEntryProps {
  row: PreparedFileRow;
}

function FileEntry(props: FileEntryProps) {
  const { row } = props;
  return (
    <li class={classes.fileEntry}>
      <div class={classes.fileHeader}>
        <Icon name="file" aria-hidden="true" class={classes.fileIcon} />
        <span title={row.path} class={classes.path}>
          <span dir="ltr" class={classes.pathText}>
            {row.path}
          </span>
        </span>
        <span class={classes.detail}>{row.detail}</span>
      </div>
      {If(row.failure, (message) => (
        <p role="alert" class={classes.error}>
          {message}
        </p>
      ))}
      {If(row.preview, (preview) => (
        <FadeScroll
          tabIndex={0}
          role="region"
          aria-label={`Preview of ${row.path}`}
          class={classes.fileBody}
        >
          <FilePreview preview={preview} />
        </FadeScroll>
      ))}
    </li>
  );
}

/** Confirm successful mutations from the result, not the requested operations. */
export function fileToolModel(props: FileToolDetailsProps) {
  const { kind, output, status, error } = props;
  const args = asRecord(props.args) ?? {};
  const data = asRecord(output);
  const rows = rowsFor(kind, args, data);
  const isRead = kind === "read_files";
  const isSearch =
    kind === "search_files" || kind === "search_file_contents" || kind === "get_file_tree";
  const isMutation = kind === "edit_files" || kind === "write_files" || kind === "delete";
  const received = status === "completed" && error == null && data !== null;
  const resultCount = kind === "edit_files" ? data?.replacements : data?.files;
  const confirmed =
    isMutation && received && typeof resultCount === "number" && resultCount === rows.length;
  const succeeded = records(data?.files).length;
  const failed = records(data?.errors).length;
  const title = TOOL_TITLES[kind][confirmed ? 1 : 0];
  const count = isRead
    ? received
      ? `${succeeded} read${failed ? ` · ${failed} failed` : ""}`
      : `${rows.length} requested`
    : isMutation
      ? kind === "edit_files"
        ? pluralize(rows.length, "replacement", "replacements")
        : pluralize(rows.length, "path", "paths")
      : "";
  const errors = isRead
    ? []
    : records(data?.errors).map((item) => string(item.message) || "File operation failed");
  const path = string(args.in) || string(args.path);
  const query = string(args.query) || string(args.regex);
  const maxResults =
    typeof args.max_results === "number" || typeof args.max_results === "string"
      ? String(args.max_results)
      : "";
  const plain = typeof output === "string" ? output : string(data?.content) || string(data?.text);
  const handled = isRead
    ? ["files", "errors"]
    : isSearch
      ? ["content", "text", "errors"]
      : ["files", "replacements", "errors"];
  const other =
    data === null
      ? null
      : Object.fromEntries(Object.entries(data).filter(([name]) => !handled.includes(name)));
  const showOther = other !== null && Object.keys(other).length > 0 && plain === "";
  const resultSummary = confirmed
    ? kind === "edit_files"
      ? `${resultCount} replacements applied`
      : `${resultCount} paths processed`
    : null;

  return {
    kind,
    rows,
    isRead,
    isSearch,
    isMutation,
    confirmed,
    title,
    count,
    path,
    query,
    maxResults,
    plain,
    errors,
    error,
    showOther,
    other,
    resultSummary,
    status,
  };
}

interface PreparedFileToolDetailsProps {
  prepared: PreparedFileToolDetails;
}

export function FileToolDetails(props: PreparedFileToolDetailsProps) {
  const { prepared } = props;
  const {
    rows,
    isSearch,
    title,
    count,
    path,
    query,
    maxResults,
    plain,
    errors,
    error,
    showOther,
    other,
    resultSummary,
  } = prepared;
  const searchMeta = isSearch
    ? [
        { label: "In", value: path, title: path },
        { label: "Query", value: query, title: query },
        { label: "Max results", value: maxResults, title: undefined },
      ].filter((item) => item.value !== "")
    : [];

  return (
    <section class={classes.root}>
      <h3 class={classes.heading}>
        {title}
        {If(!isSearch, () => (
          <span>{count}</span>
        ))}
      </h3>
      {For(searchMeta, (item) => (
        <div class={classes.query}>
          <span>{item.label}</span>
          <code title={item.title}>{item.value}</code>
        </div>
      ))}
      {If(rows.length > 0, () => (
        <ul data-entries={String(rows.length)} class={classes.files}>
          {For(rows, (row) => (
            <FileEntry row={row} />
          ))}
        </ul>
      ))}
      {If(!isSearch && rows.length === 0, () => (
        <p class={classes.empty}>No paths specified.</p>
      ))}
      {If(isSearch && plain !== "", () => (
        <pre tabIndex={0} class={classes.source}>
          <code>{plain}</code>
        </pre>
      ))}
      {If(resultSummary, (summary) => (
        <p class={classes.muted}>{summary}</p>
      ))}
      {If(error, (message) => (
        <p role="alert" class={classes.error}>
          {message}
        </p>
      ))}
      {For(errors, (message) => (
        <p role="alert" class={classes.error}>
          {message}
        </p>
      ))}
      {If(showOther, () => (
        <div class={classes.extra}>
          <h4 class={classes.extraHeading}>Additional output</h4>
          <ToolValue value={other} />
        </div>
      ))}
    </section>
  );
}

/** Show a preview only when the call includes content. */
async function prepareRow(row: FileRow): Promise<PreparedFileRow> {
  const hasBody =
    (row.before !== undefined && row.after !== undefined) || row.content !== undefined;
  return { ...row, preview: hasBody ? await buildFilePreview(row) : null };
}

/**
 * Prepare diff and syntax-highlighted rows before rendering, so the viewer needs no additional
 * async work.
 */
export async function prepareFileToolDetails(
  props: FileToolDetailsProps,
): Promise<PreparedFileToolDetails> {
  const model = fileToolModel(props);
  const rows = await Promise.all(model.rows.map(prepareRow));
  return { ...model, rows };
}
