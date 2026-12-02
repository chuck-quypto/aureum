const MAX_INPUT_BYTES = 50 * 1024 * 1024;

/**
 * Reads text files out of a .zip in the browser, so the owner can pick a
 * download as it arrives. Handles stored and deflated entries, which is
 * what Amazon's and most other exports use.
 */
export async function zipTexts(bytes: Uint8Array, wanted: (name: string) => boolean, byteLimit = MAX_INPUT_BYTES): Promise<{ name: string; text: string }[]> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let remaining = Math.min(byteLimit, MAX_INPUT_BYTES);
  function checkSize(size: number) {
    if (!(size <= remaining)) throw new Error("The selected files in the zip are too large to import.");
  }
  // End of central directory: the last 0x06054b50 within 64 KiB of the end.
  let end = -1;
  for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 65_557); i--) {
    if (view.getUint32(i, true) === 0x06054b50) { end = i; break; }
  }
  if (end < 0) throw new Error("That file is not a zip archive.");
  const count = view.getUint16(end + 10, true);
  let at = view.getUint32(end + 16, true);
  const out: { name: string; text: string }[] = [];
  for (let n = 0; n < count; n++) {
    if (view.getUint32(at, true) !== 0x02014b50) throw new Error("The zip archive is damaged.");
    const method = view.getUint16(at + 10, true);
    const size = view.getUint32(at + 20, true);
    const plainSize = view.getUint32(at + 24, true);
    const nameLength = view.getUint16(at + 28, true);
    const extraLength = view.getUint16(at + 30, true);
    const commentLength = view.getUint16(at + 32, true);
    const local = view.getUint32(at + 42, true);
    const name = new TextDecoder().decode(bytes.subarray(at + 46, at + 46 + nameLength));
    at += 46 + nameLength + extraLength + commentLength;
    if (!wanted(name)) continue;
    checkSize(plainSize);
    const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
    const data = bytes.subarray(start, start + size);
    if (method === 0) {
      checkSize(data.byteLength);
      remaining -= data.byteLength;
      out.push({ name, text: new TextDecoder().decode(data) });
    } else if (method === 8) {
      const stream = new Blob([data.slice()]).stream()
        .pipeThrough(new DecompressionStream("deflate-raw"))
        .pipeThrough(new TransformStream<Uint8Array, Uint8Array>({
          transform(chunk, controller) {
            checkSize(chunk.byteLength);
            remaining -= chunk.byteLength;
            controller.enqueue(chunk);
          },
        }));
      out.push({ name, text: await new Response(stream).text() });
    } else {
      throw new Error(`${name} is compressed in a way Aureum can't read.`);
    }
  }
  return out;
}
