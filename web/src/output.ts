export function lineBreaks(text: string) {
  let count = 0;
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) count++;
  return count;
}

export function lineCount(text: string) {
  return lineBreaks(text) + (text && !text.endsWith('\n') ? 1 : 0);
}

export function outputParts(text: string, first: number, highlights: number[], length: number) {
  // Limit the number of DOM elements even when the entire buffer contains short lines.
  const count = lineCount(text);
  const interval = count <= 2000 ? 1 : count <= 20000 ? 10 : count <= 200000 ? 100 : 1000;
  const parts: { number?: number; match?: number; text: string }[] = [];
  let start = 0;
  let match = 0;
  for (let i = 0; i < count; i += interval) {
    let end = start;
    for (let j = 0; j < interval && end < text.length; j++) {
      const newline = text.indexOf('\n', end);
      end = newline < 0 ? text.length : newline + 1;
    }
    parts.push({ number: first + i, text: '' });
    while (match < highlights.length && highlights[match] < end) {
      const index = highlights[match++];
      parts.push({ text: text.slice(start, index) });
      parts.push({ match: index, text: text.slice(index, index + length) });
      start = index + length;
    }
    parts.push({ text: text.slice(start, end) });
    start = end;
  }
  return parts;
}
