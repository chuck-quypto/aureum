import { test } from "node:test";
import assert from "node:assert/strict";
import { zipTexts } from "../src/zip.ts";

// A zip holding "a.txt" (stored) and "dir/b.csv" (deflated), made with Python's zipfile.
const ZIP = "UEsDBBQAAAAAAAAAIUiGphA2BQAAAAUAAAAFAAAAYS50eHRoZWxsb1BLAwQUAAAACAAAACFIvwI20AwAAAAYAAAACQAAAGRpci9iLmNzdkvUSeIy1DHiSkSjAVBLAQIUAxQAAAAAAAAAIUiGphA2BQAAAAUAAAAFAAAAAAAAAAAAAACAAQAAAABhLnR4dFBLAQIUAxQAAAAIAAAAIUi/AjbQDAAAABgAAAAJAAAAAAAAAAAAAACAASgAAABkaXIvYi5jc3ZQSwUGAAAAAAIAAgBqAAAAWwAAAAAA";

test("reads stored and deflated entries", async () => {
  const bytes = Uint8Array.from(Buffer.from(ZIP, "base64"));
  const all = await zipTexts(bytes, () => true);
  assert.deepEqual(all.map(f => f.name), ["a.txt", "dir/b.csv"]);
  assert.equal(all[0].text, "hello");
  const csv = await zipTexts(bytes, name => name.endsWith(".csv"));
  assert.equal(csv.length, 1);
  assert.equal(csv[0].text, "a,b\n1,2\n".repeat(3));
});

test("rejects other files", async () => {
  await assert.rejects(zipTexts(new TextEncoder().encode("not a zip at all, sorry about that"), () => true));
});

function firstCentralEntry(bytes: Buffer): number {
  const endOfDirectory = bytes.length - 22; // This fixture has no archive comment.
  return bytes.readUInt32LE(endOfDirectory + 16);
}

test("rejects a truncated archive or a damaged central directory", async () => {
  const bytes = Buffer.from(ZIP, "base64");
  await assert.rejects(zipTexts(bytes.subarray(0, -1), () => true), /not a zip archive/);
  bytes.writeUInt32LE(0, firstCentralEntry(bytes));
  await assert.rejects(zipTexts(bytes, () => true), /zip archive is damaged/);
});

test("an unsupported method is reported only when that entry is wanted", async () => {
  const bytes = Buffer.from(ZIP, "base64");
  bytes.writeUInt16LE(12, 8); // Local header compression method.
  bytes.writeUInt16LE(12, firstCentralEntry(bytes) + 10);
  await assert.rejects(zipTexts(bytes, () => true), /a\.txt is compressed in a way Aureum can't read/);
  assert.deepEqual(await zipTexts(bytes, name => name.endsWith(".csv")), [
    { name: "dir/b.csv", text: "a,b\n1,2\n".repeat(3) },
  ]);
});

test("rejects a deflated entry with an incomplete payload", async () => {
  const bytes = Buffer.from(ZIP, "base64");
  const lastEntry = bytes.lastIndexOf(Buffer.from("PK\x01\x02", "latin1"));
  bytes.writeUInt32LE(1, lastEntry + 20); // Only one byte of the deflate stream is available.
  await assert.rejects(zipTexts(bytes, name => name.endsWith(".csv")));
});

test("finds the directory through the maximum ZIP comment in a byte subarray", async () => {
  const archive = Buffer.from(ZIP, "base64");
  const comment = Buffer.alloc(65_535, 0x61);
  archive.writeUInt16LE(comment.length, archive.length - 2);
  const bytes = Buffer.concat([Buffer.alloc(7), archive, comment]).subarray(7);
  assert.deepEqual(await zipTexts(bytes, name => name === "a.txt"), [{ name: "a.txt", text: "hello" }]);
});

test("the byte budget covers all selected entries, including stored files", async () => {
  const bytes = Uint8Array.from(Buffer.from(ZIP, "base64"));
  const csv = (name: string) => name.endsWith(".csv");
  assert.equal((await zipTexts(bytes, csv, 24))[0].text, "a,b\n1,2\n".repeat(3));
  assert.equal((await zipTexts(bytes, () => true, 29)).length, 2);
  await assert.rejects(zipTexts(bytes, () => true, 28), /too large/i);
  await assert.rejects(zipTexts(bytes, name => name === "a.txt", 4), /too large/i);
});

test("counts the decoded bytes even when the directory understates the size", async () => {
  const bytes = Buffer.from(ZIP, "base64");
  const directory = bytes.readUInt32LE(bytes.length - 6);
  const secondEntry = directory + 46 + "a.txt".length;
  bytes.writeUInt32LE(0, directory + 24);
  bytes.writeUInt32LE(0, secondEntry + 24);
  await assert.rejects(zipTexts(bytes, name => name === "a.txt", 4), /too large/i);
  await assert.rejects(zipTexts(bytes, name => name.endsWith(".csv"), 23), /too large/i);
  await assert.rejects(zipTexts(bytes, () => true, 28), /too large/i);
});
