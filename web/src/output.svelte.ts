export const pageLines = 256;

// Only the last page can change. A new page always starts on a line boundary.
export class OutputBuffer {
  private decoder = new TextDecoder();
  private bytes: Uint8Array<ArrayBuffer>[] = [];
  private breaks = 0;
  pages = $state<string[]>([]);
  offset = $state(0);
  lines = $state(0);
  info = $state('');
  loading = $state(false);

  append(chunk: number[], final: boolean) {
    const data = new Uint8Array(chunk);
    if (data.length) {
      this.bytes.push(data);
      this.offset += data.length;
    }
    const text = this.decoder.decode(data, { stream: !final });
    if (!text) return;
    let start = 0;
    let page = Math.floor(this.breaks / pageLines);
    for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) {
      if (++this.breaks % pageLines === 0) {
        this.pages[page] = (this.pages[page] ?? '') + text.slice(start, i + 1);
        page++;
        start = i + 1;
      }
    }
    if (start < text.length) this.pages[page] = (this.pages[page] ?? '') + text.slice(start);
    this.lines = this.breaks + Number(!text.endsWith('\n'));
  }

  file() {
    return new Blob(this.bytes, { type: 'application/octet-stream' });
  }
}

export function pattern(query: string) {
  const literal = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp(literal, 'giu');
}

export function outputParts(text: string, first: number, query: string, current: number) {
  const parts: { number?: number; match?: number; text: string }[] = [];
  const matches = query ? text.matchAll(pattern(query)) : null;
  let match = matches?.next().value;
  let start = 0;
  let index = 0;
  for (let line = first; start < text.length; line++) {
    const newline = text.indexOf('\n', start);
    const end = newline < 0 ? text.length : newline + 1;
    parts.push({ number: line, text: '' });
    while (match && match.index < end) {
      if (index < 1000 || index === current) {
        parts.push({ text: text.slice(start, match.index) });
        parts.push({ match: index, text: match[0] });
        start = match.index + match[0].length;
      }
      index++;
      match = matches?.next().value;
    }
    parts.push({ text: text.slice(start, end) });
    start = end;
  }
  return parts;
}
