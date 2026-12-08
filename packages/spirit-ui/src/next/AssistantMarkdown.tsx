import { Fragment, type ReactNode } from "react";

import { CopyButton } from "./MessageActions";

/**
 * Safe Markdown for assistant replies. Everything is built as React elements, so raw HTML in the
 * source is shown as text (React escapes it), no `dangerouslySetInnerHTML`, and no runtime
 * style elements (the Tauri CSP forbids them; styling lives in `theme.css`).
 */

const SAFE_PROTOCOLS = /^(https?:|mailto:|file:)/i;

/** Drops C0 control characters, DEL and whitespace (kept as a code check, not a control-char regex). */
function stripControlAndSpace(value: string): string {
  let out = "";
  for (const ch of value) {
    const code = ch.charCodeAt(0);
    if (code <= 0x1f || code === 0x7f || /\s/.test(ch)) continue;
    out += ch;
  }
  return out;
}

/** Only http(s), mailto and file URLs (and relative `#`/`/` paths) may become links. */
export function safeHref(raw: string): string | null {
  const url = stripControlAndSpace(raw.trim());
  if (!url) return null;
  if (SAFE_PROTOCOLS.test(url)) return url;
  return null;
}

// ───────────────────────── inline ─────────────────────────

const INLINE_RE =
  /(`+)([\s\S]*?[^`])\1(?!`)|\*\*([\s\S]+?)\*\*|__([\s\S]+?)__|~~([\s\S]+?)~~|\*([^\s*][\s\S]*?)\*|(?<![\w])_([^\s_][\s\S]*?)_(?![\w])|\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)|<((?:https?:\/\/|mailto:)[^>\s]+)>|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])/g;

export function renderInline(text: string, keyPrefix = "i"): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  let n = 0;
  for (const m of text.matchAll(INLINE_RE)) {
    const index = m.index ?? 0;
    if (index > last) out.push(text.slice(last, index));
    const key = `${keyPrefix}${n++}`;
    if (m[1] !== undefined) {
      out.push(<code key={key}>{m[2]!.replace(/^ (.*) $/, "$1")}</code>);
    } else if (m[3] !== undefined || m[4] !== undefined) {
      out.push(<strong key={key}>{renderInline(m[3] ?? m[4]!, key)}</strong>);
    } else if (m[5] !== undefined) {
      out.push(<del key={key}>{renderInline(m[5], key)}</del>);
    } else if (m[6] !== undefined || m[7] !== undefined) {
      out.push(<em key={key}>{renderInline(m[6] ?? m[7]!, key)}</em>);
    } else if (m[8] !== undefined) {
      const href = safeHref(m[9]!);
      out.push(
        href ? (
          <a key={key} href={href} target="_blank" rel="noopener noreferrer">
            {renderInline(m[8], key)}
          </a>
        ) : (
          <Fragment key={key}>{m[8]}</Fragment>
        ),
      );
    } else {
      const url = m[10] ?? m[11]!;
      const href = safeHref(url);
      out.push(
        href ? (
          <a key={key} href={href} target="_blank" rel="noopener noreferrer">
            {url}
          </a>
        ) : (
          url
        ),
      );
    }
    last = index + m[0].length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

// ───────────────────────── code highlighting ─────────────────────────

const KEYWORDS = new Set(
  (
    "as async await break case catch class const continue def default defer do elif else enum except export extends " +
    "false fi finally fn for from func function go if impl import in interface is let lambda loop match mod mut new nil " +
    "none null not of or pass pub raise return self static struct switch then this throw true try type typeof use var " +
    "where while with yield and"
  ).split(" "),
);

const TOKEN_RE =
  /(\/\/[^\n]*|#[^\n]*|\/\*[\s\S]*?\*\/)|("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`)|(\b\d[\d_.]*\b)|([A-Za-z_][A-Za-z0-9_]*)/g;

/** Token-level classes only (`nx-tok-*`); languages without comments/keywords degrade to plain text. */
export function highlight(code: string, lang: string): ReactNode[] {
  const plain = !lang || /^(text|txt|plain|plaintext|diff|log|output)$/i.test(lang);
  if (plain) return [code];
  const hashComments = /^(sh|bash|zsh|shell|python|py|ruby|rb|yaml|yml|toml|ini|make|dockerfile|r)$/i.test(lang);
  const slashComments = !hashComments && !/^(json|sql|html|xml|css)$/i.test(lang);
  const out: ReactNode[] = [];
  let last = 0;
  let n = 0;
  for (const m of code.matchAll(TOKEN_RE)) {
    const index = m.index ?? 0;
    const tok = m[0];
    let cls: string | null = null;
    if (m[1] !== undefined) {
      const isHash = tok.startsWith("#");
      cls = isHash ? (hashComments ? "comment" : null) : slashComments || tok.startsWith("/*") ? "comment" : null;
    } else if (m[2] !== undefined) cls = "string";
    else if (m[3] !== undefined) cls = "number";
    else if (KEYWORDS.has(tok)) cls = "keyword";
    if (!cls) continue;
    if (index > last) out.push(code.slice(last, index));
    out.push(
      <span key={n++} className={`nx-tok nx-tok--${cls}`}>
        {tok}
      </span>,
    );
    last = index + tok.length;
  }
  if (last < code.length) out.push(code.slice(last));
  return out;
}

export function CodeBlock({ code, lang }: { code: string; lang: string }) {
  return (
    <div className="nx-md__code" data-testid="md-code">
      <div className="nx-md__code-head">
        <span className="nx-md__code-lang" data-testid="md-code-lang">
          {lang || "text"}
        </span>
        <CopyButton
          getText={() => code}
          className="nx-md__code-copy"
          label="Copy code"
          testId="md-code-copy"
        />
      </div>
      <pre className="nx-md__pre">
        <code>{highlight(code, lang)}</code>
      </pre>
    </div>
  );
}

// ───────────────────────── blocks ─────────────────────────

type Align = "left" | "center" | "right" | undefined;
interface ListItem {
  task: boolean | null;
  lines: string[];
}

const FENCE_RE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)[^`]*$/;
const HEADING_RE = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/;
const HR_RE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
const LIST_RE = /^( *)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const TABLE_SEP_RE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function splitRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
  return s.split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, "|"));
}

function isBlockStart(line: string): boolean {
  return FENCE_RE.test(line) || HEADING_RE.test(line) || HR_RE.test(line) || /^ {0,3}>/.test(line) || LIST_RE.test(line);
}

function renderBlocks(src: string, keyPrefix: string): ReactNode[] {
  const lines = src.replace(/\r\n?/g, "\n").split("\n");
  const out: ReactNode[] = [];
  let i = 0;
  let k = 0;
  const key = () => `${keyPrefix}b${k++}`;

  while (i < lines.length) {
    const line = lines[i]!;
    if (line.trim() === "") {
      i++;
      continue;
    }
    const fence = FENCE_RE.exec(line);
    if (fence) {
      const marker = fence[1]!;
      const body: string[] = [];
      i++;
      while (i < lines.length && !new RegExp(`^ {0,3}${marker[0] === "`" ? "`" : "~"}{${marker.length},}\\s*$`).test(lines[i]!)) {
        body.push(lines[i]!);
        i++;
      }
      i++; // closing fence (or end of a still-streaming block)
      out.push(<CodeBlock key={key()} code={body.join("\n")} lang={fence[2] ?? ""} />);
      continue;
    }
    const heading = HEADING_RE.exec(line);
    if (heading) {
      const level = heading[1]!.length;
      const Tag = `h${level}` as "h1";
      const kk = key();
      out.push(
        <Tag key={kk} className="nx-md__h">
          {renderInline(heading[2]!, kk)}
        </Tag>,
      );
      i++;
      continue;
    }
    if (HR_RE.test(line)) {
      out.push(<hr key={key()} className="nx-md__hr" />);
      i++;
      continue;
    }
    if (/^ {0,3}>/.test(line)) {
      const body: string[] = [];
      while (i < lines.length && /^ {0,3}>/.test(lines[i]!)) {
        body.push(lines[i]!.replace(/^ {0,3}> ?/, ""));
        i++;
      }
      const kk = key();
      out.push(
        <blockquote key={kk} className="nx-md__quote">
          {renderBlocks(body.join("\n"), kk)}
        </blockquote>,
      );
      continue;
    }
    if (i + 1 < lines.length && line.includes("|") && TABLE_SEP_RE.test(lines[i + 1]!) && lines[i + 1]!.includes("-")) {
      const head = splitRow(line);
      const aligns: Align[] = splitRow(lines[i + 1]!).map((c) =>
        c.startsWith(":") && c.endsWith(":") ? "center" : c.endsWith(":") ? "right" : c.startsWith(":") ? "left" : undefined,
      );
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i]!.trim() !== "" && lines[i]!.includes("|")) {
        rows.push(splitRow(lines[i]!));
        i++;
      }
      const kk = key();
      out.push(
        <div key={kk} className="nx-md__table-wrap" tabIndex={0} role="region" aria-label="Table">
          <table className="nx-md__table">
            <thead>
              <tr>
                {head.map((c, ci) => (
                  <th key={ci} style={aligns[ci] ? { textAlign: aligns[ci] } : undefined}>
                    {renderInline(c, `${kk}h${ci}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, ri) => (
                <tr key={ri}>
                  {head.map((_, ci) => (
                    <td key={ci} style={aligns[ci] ? { textAlign: aligns[ci] } : undefined}>
                      {renderInline(r[ci] ?? "", `${kk}r${ri}c${ci}`)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }
    const list = LIST_RE.exec(line);
    if (list) {
      const baseIndent = list[1]!.length;
      const ordered = /\d/.test(list[2]!);
      const start = ordered ? parseInt(list[2]!, 10) : undefined;
      const items: ListItem[] = [];
      while (i < lines.length) {
        const cur = lines[i]!;
        const m = LIST_RE.exec(cur);
        if (m && m[1]!.length === baseIndent && /\d/.test(m[2]!) === ordered) {
          const task = /^\[([ xX])\]\s+/.exec(m[3]!);
          items.push({
            task: task ? task[1]!.toLowerCase() === "x" : null,
            lines: [task ? m[3]!.slice(task[0].length) : m[3]!],
          });
          i++;
        } else if (items.length > 0 && cur.trim() === "" && i + 1 < lines.length && /^ +\S/.test(lines[i + 1]!) && lines[i + 1]!.search(/\S/) > baseIndent) {
          items[items.length - 1]!.lines.push("");
          i++;
        } else if (items.length > 0 && cur.trim() !== "" && cur.search(/\S/) > baseIndent) {
          items[items.length - 1]!.lines.push(cur.slice(Math.min(cur.search(/\S/), baseIndent + 2)));
          i++;
        } else break;
      }
      const kk = key();
      const children = items.map((item, ii) => {
        const body = item.lines.join("\n");
        const blocks = renderBlocks(body, `${kk}l${ii}`);
        return (
          <li key={ii} className={item.task !== null ? "nx-md__task" : undefined}>
            {item.task !== null ? (
              <input type="checkbox" checked={item.task} readOnly disabled aria-label={item.task ? "Done" : "Not done"} />
            ) : null}
            <div className="nx-md__li">{blocks}</div>
          </li>
        );
      });
      out.push(
        ordered ? (
          <ol key={kk} className="nx-md__list" start={start !== 1 ? start : undefined}>
            {children}
          </ol>
        ) : (
          <ul key={kk} className="nx-md__list">
            {children}
          </ul>
        ),
      );
      continue;
    }
    // paragraph
    const para: string[] = [line];
    i++;
    while (i < lines.length && lines[i]!.trim() !== "" && !isBlockStart(lines[i]!)) {
      para.push(lines[i]!);
      i++;
    }
    const kk = key();
    const nodes: ReactNode[] = [];
    para.forEach((l, li) => {
      if (li > 0) nodes.push(<br key={`${kk}br${li}`} />);
      nodes.push(...renderInline(l.trim(), `${kk}p${li}`));
    });
    out.push(
      <p key={kk} className="nx-md__p">
        {nodes}
      </p>,
    );
  }
  return out;
}

export function AssistantMarkdown({ text, className }: { text: string; className?: string }) {
  return (
    <div className={`nx-md${className ? ` ${className}` : ""}`} data-testid="assistant-markdown">
      {renderBlocks(text, "m")}
    </div>
  );
}
