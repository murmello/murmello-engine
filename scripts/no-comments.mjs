import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

const ALLOWED = [
  /^\/\/\s*biome-ignore/,
  /^\/\/\s*@ts-/,
  /^\/\/\/\s*<reference/,
  /^\/\/\s*eslint/,
  /^\/\*\s*eslint/,
  /^\/\*!/,
  /SPDX-License-Identifier/,
];

const isIdent = (c) => c !== undefined && /[\p{L}\p{N}_$]/u.test(c);
const isSpace = (c) => c === ' ' || c === '\t' || c === '\n' || c === '\r';

function scanQuoted(text, i, quote) {
  let j = i + 1;
  while (j < text.length && text[j] !== quote) j += text[j] === '\\' ? 2 : 1;
  if (j >= text.length) throw new Error(`unterminated string at ${i}`);
  return j + 1;
}

function scriptComments(text) {
  const comments = [];
  const n = text.length;
  let i = text.startsWith('#!') ? text.indexOf('\n') : 0;
  if (i < 0) return comments;
  const braces = [];
  let regexAllowed = true;
  const keywordsBeforeExpression = new Set([
    'return',
    'typeof',
    'instanceof',
    'in',
    'of',
    'new',
    'delete',
    'void',
    'throw',
    'case',
    'do',
    'else',
    'yield',
    'await',
  ]);

  const template = (start) => {
    let j = start;
    while (j < n) {
      if (text[j] === '\\') {
        j += 2;
      } else if (text[j] === '`') {
        return { end: j + 1, open: false };
      } else if (text[j] === '$' && text[j + 1] === '{') {
        return { end: j + 2, open: true };
      } else {
        j += 1;
      }
    }
    throw new Error(`unterminated template at ${start}`);
  };

  while (i < n) {
    const c = text[i];
    if (isSpace(c)) {
      i += 1;
      continue;
    }
    if (c === '/' && text[i + 1] === '/') {
      let j = text.indexOf('\n', i);
      if (j < 0) j = n;
      comments.push([i, j]);
      i = j;
      continue;
    }
    if (c === '/' && text[i + 1] === '*') {
      const j = text.indexOf('*/', i + 2);
      if (j < 0) throw new Error(`unterminated comment at ${i}`);
      comments.push([i, j + 2]);
      i = j + 2;
      continue;
    }
    if (c === '"' || c === "'") {
      i = scanQuoted(text, i, c);
      regexAllowed = false;
      continue;
    }
    if (c === '`') {
      const t = template(i + 1);
      i = t.end;
      if (t.open) {
        braces.push('template');
        regexAllowed = true;
      } else {
        regexAllowed = false;
      }
      continue;
    }
    if (c === '{') {
      braces.push('code');
      i += 1;
      regexAllowed = true;
      continue;
    }
    if (c === '}') {
      const kind = braces.pop();
      if (kind === 'template') {
        const t = template(i + 1);
        i = t.end;
        if (t.open) {
          braces.push('template');
          regexAllowed = true;
        } else {
          regexAllowed = false;
        }
      } else {
        i += 1;
        regexAllowed = true;
      }
      continue;
    }
    if (c === '/' && regexAllowed) {
      let j = i + 1;
      let inClass = false;
      while (j < n && (inClass || text[j] !== '/')) {
        if (text[j] === '\n') throw new Error(`unterminated regex at ${i}`);
        if (text[j] === '\\') j += 1;
        else if (text[j] === '[') inClass = true;
        else if (text[j] === ']') inClass = false;
        j += 1;
      }
      j += 1;
      while (isIdent(text[j])) j += 1;
      i = j;
      regexAllowed = false;
      continue;
    }
    if (isIdent(c)) {
      let j = i;
      while (j < n && isIdent(text[j])) j += 1;
      const word = text.slice(i, j);
      regexAllowed = keywordsBeforeExpression.has(word);
      i = j;
      continue;
    }
    regexAllowed = c !== ')' && c !== ']';
    i += 1;
  }
  return comments;
}

function rustComments(text) {
  const comments = [];
  const n = text.length;
  let i = 0;
  const prevIdent = (k) => k > 0 && isIdent(text[k - 1]);
  while (i < n) {
    const c = text[i];
    if (isSpace(c)) {
      i += 1;
      continue;
    }
    if (text.startsWith('//', i)) {
      let j = text.indexOf('\n', i);
      if (j < 0) j = n;
      comments.push([i, j]);
      i = j;
      continue;
    }
    if (text.startsWith('/*', i)) {
      let depth = 1;
      let j = i + 2;
      while (depth > 0) {
        if (j >= n) throw new Error(`unterminated comment at ${i}`);
        if (text.startsWith('/*', j)) {
          depth += 1;
          j += 2;
        } else if (text.startsWith('*/', j)) {
          depth -= 1;
          j += 2;
        } else {
          j += 1;
        }
      }
      comments.push([i, j]);
      i = j;
      continue;
    }
    const raw = /^(?:b|c)?r(#*)"/.exec(text.slice(i, i + 300));
    if (raw && !prevIdent(i)) {
      const close = `"${raw[1]}`;
      const j = text.indexOf(close, i + raw[0].length);
      if (j < 0) throw new Error(`unterminated raw string at ${i}`);
      i = j + close.length;
      continue;
    }
    if (c === '"' || ((c === 'b' || c === 'c') && text[i + 1] === '"' && !prevIdent(i))) {
      i = scanQuoted(text, c === '"' ? i : i + 1, '"');
      continue;
    }
    if (c === "'" || (c === 'b' && text[i + 1] === "'" && !prevIdent(i))) {
      const k = c === "'" ? i + 1 : i + 2;
      if (text[k] === '\\') {
        i = scanQuoted(text, k - 1, "'");
        continue;
      }
      const ch = String.fromCodePoint(text.codePointAt(k));
      if (text[k + ch.length] === "'") {
        i = k + ch.length + 1;
        continue;
      }
      i = k;
      continue;
    }
    if (isIdent(c)) {
      while (i < n && isIdent(text[i])) i += 1;
      continue;
    }
    i += 1;
  }
  return comments;
}

function shellComments(text) {
  const comments = [];
  const n = text.length;
  const stack = [];
  let wordStart = true;
  let i = 0;
  while (i < n) {
    const c = text[i];
    const top = stack.at(-1);
    if (top === 'dq' || top === 'brace') {
      if (c === '\\') {
        i += 2;
      } else if (top === 'dq' && c === '"') {
        stack.pop();
        i += 1;
      } else if (top === 'brace' && c === '}') {
        stack.pop();
        i += 1;
      } else if (top === 'brace' && c === "'") {
        i = text.indexOf("'", i + 1) + 1;
      } else if (top === 'brace' && c === '"') {
        stack.push('dq');
        i += 1;
      } else if (text.startsWith('${', i)) {
        stack.push('brace');
        i += 2;
      } else if (text.startsWith('$(', i)) {
        stack.push('paren');
        i += 2;
        wordStart = true;
      } else {
        i += 1;
      }
      continue;
    }
    if (c === '#' && wordStart) {
      let j = text.indexOf('\n', i);
      if (j < 0) j = n;
      comments.push([i, j]);
      i = j;
      continue;
    }
    if (c === '\\') {
      i += 2;
      wordStart = false;
    } else if (c === "'") {
      i = text[i - 1] === '$' ? scanQuoted(text, i, "'") : text.indexOf("'", i + 1) + 1;
      if (i === 0) throw new Error('unterminated quote');
      wordStart = false;
    } else if (c === '"') {
      stack.push('dq');
      i += 1;
      wordStart = false;
    } else if (text.startsWith('${', i)) {
      stack.push('brace');
      i += 2;
      wordStart = false;
    } else if (text.startsWith('$(', i)) {
      stack.push('paren');
      i += 2;
      wordStart = true;
    } else if (c === '$') {
      i += '#?$!@*-0123456789'.includes(text[i + 1] ?? ' ') ? 2 : 1;
      wordStart = false;
    } else if (c === '(') {
      if (top === 'paren') stack.push('paren');
      i += 1;
      wordStart = true;
    } else if (c === ')') {
      if (top === 'paren') stack.pop();
      i += 1;
      wordStart = true;
    } else {
      wordStart = isSpace(c) || ';&|<>`'.includes(c);
      i += 1;
    }
  }
  return comments;
}

function tomlComments(text) {
  const comments = [];
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (text.startsWith('"""', i) || text.startsWith("'''", i)) {
      i = text.indexOf(text.slice(i, i + 3), i + 3) + 3;
    } else if (c === '"') {
      i = scanQuoted(text, i, '"');
    } else if (c === "'") {
      i = text.indexOf("'", i + 1) + 1;
    } else if (c === '#') {
      let j = text.indexOf('\n', i);
      if (j < 0) j = text.length;
      comments.push([i, j]);
      i = j;
    } else {
      i += 1;
    }
  }
  return comments;
}

function yamlComments(text) {
  const comments = [];
  let offset = 0;
  for (const line of text.split('\n')) {
    let quote = null;
    for (let k = 0; k < line.length; k += 1) {
      const c = line[k];
      if (quote) {
        if (c === quote) quote = null;
      } else if (c === '"' || c === "'") {
        quote = c;
      } else if (c === '#' && (k === 0 || isSpace(line[k - 1]))) {
        comments.push([offset + k, offset + line.length]);
        break;
      }
    }
    offset += line.length + 1;
  }
  return comments;
}

function cssComments(text) {
  const comments = [];
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c === '"' || c === "'") {
      i = scanQuoted(text, i, c);
    } else if (text.startsWith('/*', i)) {
      const j = text.indexOf('*/', i + 2);
      comments.push([i, j + 2]);
      i = j + 2;
    } else {
      i += 1;
    }
  }
  return comments;
}

function lexerFor(file) {
  if (/\.(ts|tsx|mts|cts|js|jsx|mjs|cjs)$/.test(file)) return scriptComments;
  if (file.endsWith('.rs')) return rustComments;
  if (file.endsWith('.toml')) return tomlComments;
  if (/\.ya?ml$/.test(file)) return yamlComments;
  if (file.endsWith('.css')) return cssComments;
  if (/\.(sh|bash|zsh)$/.test(file) || file.startsWith('engine/src/terminals/shell/')) return shellComments;
  return null;
}

const files = execFileSync('git', ['ls-files'], { cwd: root, encoding: 'utf8' }).split('\n').filter(Boolean);
const found = [];
for (const file of files) {
  const lexer = lexerFor(file);
  const full = path.join(root, file);
  if (!lexer || !existsSync(full)) continue;
  const text = readFileSync(full, 'utf8');
  let comments;
  try {
    comments = lexer(text);
  } catch (error) {
    found.push(`${file}: could not be read for comments: ${error.message}`);
    continue;
  }
  for (const [start, end] of comments) {
    const body = text.slice(start, end);
    if (start === 0 && body.startsWith('#!')) continue;
    if (ALLOWED.some((allowed) => allowed.test(body))) continue;
    const line = text.slice(0, start).split('\n').length;
    found.push(`${file}:${line}: ${body.split('\n')[0]}`);
  }
}

if (found.length > 0) {
  console.error(`Comments are not allowed in the code:\n${found.join('\n')}`);
  process.exitCode = 1;
}
