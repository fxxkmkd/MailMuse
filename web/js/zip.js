const encoder = new TextEncoder();

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

/** Build a UTF-8 ZIP archive using the stored method (no compression). */
export async function zipFiles(files) {
  const entries = [];
  let offset = 0;
  const seenNames = new Map();
  const localParts = [];
  for (const file of files) {
    const originalName = file.name || 'file';
    const duplicate = (seenNames.get(originalName) || 0) + 1;
    seenNames.set(originalName, duplicate);
    const dot = originalName.lastIndexOf('.');
    const nameText = duplicate === 1 ? originalName : dot > 0
      ? `${originalName.slice(0, dot)} (${duplicate})${originalName.slice(dot)}`
      : `${originalName} (${duplicate})`;
    const name = encoder.encode(nameText);
    const data = new Uint8Array(await file.arrayBuffer());
    const crc = crc32(data);
    const header = new Uint8Array(30 + name.length);
    const view = new DataView(header.buffer);
    view.setUint32(0, 0x04034b50, true); view.setUint16(4, 20, true); view.setUint16(6, 0x800, true);
    view.setUint16(8, 0, true); view.setUint32(14, crc, true); view.setUint32(18, data.length, true);
    view.setUint32(22, data.length, true); view.setUint16(26, name.length, true); header.set(name, 30);
    localParts.push(header, data);
    entries.push({ name, crc, size: data.length, offset });
    offset += header.length + data.length;
  }
  const centralParts = [];
  for (const entry of entries) {
    const header = new Uint8Array(46 + entry.name.length);
    const view = new DataView(header.buffer);
    view.setUint32(0, 0x02014b50, true); view.setUint16(4, 20, true); view.setUint16(6, 20, true);
    view.setUint16(8, 0x800, true); view.setUint16(10, 0, true); view.setUint32(16, entry.crc, true);
    view.setUint32(20, entry.size, true); view.setUint32(24, entry.size, true);
    view.setUint16(28, entry.name.length, true); view.setUint32(42, entry.offset, true); header.set(entry.name, 46);
    centralParts.push(header);
  }
  const centralSize = centralParts.reduce((sum, part) => sum + part.length, 0);
  const end = new Uint8Array(22);
  const endView = new DataView(end.buffer);
  endView.setUint32(0, 0x06054b50, true); endView.setUint16(8, entries.length, true);
  endView.setUint16(10, entries.length, true); endView.setUint32(12, centralSize, true);
  endView.setUint32(16, offset, true);
  const archive = new Blob([...localParts, ...centralParts, end], { type: 'application/zip' });
  return new File([archive], `附件_${new Date().toISOString().replace(/[:.]/g, '-')}.zip`, { type: 'application/zip' });
}
