import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const RES_STRING_POOL_TYPE = 0x0001;
const RES_TABLE_TYPE = 0x0002;
const RES_XML_TYPE = 0x0003;
const RES_XML_START_ELEMENT_TYPE = 0x0102;
const RES_XML_RESOURCE_MAP_TYPE = 0x0180;
const RES_TABLE_PACKAGE_TYPE = 0x0200;
const RES_TABLE_TYPE_TYPE = 0x0201;

const TYPE_REFERENCE = 0x01;
const TYPE_STRING = 0x03;
const TYPE_INT_DEC = 0x10;
const TYPE_INT_HEX = 0x11;

const ATTR_RES_LABEL = 0x01010001;
const ATTR_RES_MIN_SDK = 0x0101020c;
const ATTR_RES_VERSION_CODE = 0x0101021b;
const ATTR_RES_VERSION_NAME = 0x0101021c;
const ATTR_RES_TARGET_SDK = 0x01010270;

const APK_SIG_BLOCK_MAGIC = Buffer.from('APK Sig Block 42', 'ascii');
const MAX_MANIFEST_BYTES = 16 * 1024 * 1024;
const MAX_ARSC_BYTES = 64 * 1024 * 1024;

export function escapeXml(raw) {
  return String(raw || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

export function escapeHtml(raw) {
  return String(raw || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes < 1024) return `${bytes || 0} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function unescapeXml(raw) {
  return String(raw || '')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');
}

function openZipDirectory(fd, label) {
  const stat = fs.fstatSync(fd);
  const fileSize = stat.size;
  if (fileSize < 22) {
    throw new Error(`File is too small to be a valid ${label} archive.`);
  }
  const tailLen = Math.min(fileSize, 65557);
  const tail = Buffer.alloc(tailLen);
  fs.readSync(fd, tail, 0, tailLen, fileSize - tailLen);

  let eocdPos = -1;
  for (let i = tailLen - 22; i >= 0; i -= 1) {
    if (tail.readUInt32LE(i) === 0x06054b50) {
      eocdPos = i;
      break;
    }
  }
  if (eocdPos < 0) {
    throw new Error(`Not a valid ZIP/${label} archive (missing end-of-central-directory).`);
  }

  let cdSize = tail.readUInt32LE(eocdPos + 12);
  let cdOffset = tail.readUInt32LE(eocdPos + 16);

  if ((cdSize === 0xffffffff || cdOffset === 0xffffffff) && eocdPos >= 20) {
    const locPos = eocdPos - 20;
    if (tail.readUInt32LE(locPos) === 0x07064b50) {
      const zip64EocdOffset = Number(tail.readBigUInt64LE(locPos + 8));
      if (zip64EocdOffset >= 0 && zip64EocdOffset + 56 <= fileSize) {
        const z64 = Buffer.alloc(56);
        fs.readSync(fd, z64, 0, 56, zip64EocdOffset);
        if (z64.readUInt32LE(0) === 0x06064b50) {
          cdSize = Number(z64.readBigUInt64LE(40));
          cdOffset = Number(z64.readBigUInt64LE(48));
        }
      }
    }
  }

  if (cdOffset < 0 || cdSize < 0 || cdOffset + cdSize > fileSize) {
    throw new Error(`Corrupt ZIP/${label} central directory.`);
  }

  const cd = Buffer.alloc(cdSize);
  fs.readSync(fd, cd, 0, cdSize, cdOffset);
  return { fileSize, cdOffset, cd };
}

function readZipEntryBuffer(fd, fileSize, entry, maxBytes = MAX_MANIFEST_BYTES) {
  if (!entry) return null;
  if (entry.uncompSize > maxBytes || entry.compSize > maxBytes) return null;
  const localHeader = Buffer.alloc(30);
  fs.readSync(fd, localHeader, 0, 30, entry.localHeaderOffset);
  if (localHeader.readUInt32LE(0) !== 0x04034b50) {
    throw new Error(`Corrupt local ZIP header for ${entry.name}.`);
  }
  const localNameLen = localHeader.readUInt16LE(26);
  const localExtraLen = localHeader.readUInt16LE(28);
  const dataStart = entry.localHeaderOffset + 30 + localNameLen + localExtraLen;
  if (dataStart + entry.compSize > fileSize) {
    throw new Error(`Truncated ZIP entry for ${entry.name}.`);
  }
  const raw = Buffer.alloc(entry.compSize);
  fs.readSync(fd, raw, 0, entry.compSize, dataStart);
  if (entry.method === 0) return raw;
  if (entry.method === 8) return zlib.inflateRawSync(raw, { maxOutputLength: maxBytes });
  throw new Error(`Unsupported ZIP compression method (${entry.method}) for ${entry.name}.`);
}

function iterateCentralDirectory(cd, onEntry) {
  let offset = 0;
  while (offset + 46 <= cd.length) {
    if (cd.readUInt32LE(offset) !== 0x02014b50) break;
    const method = cd.readUInt16LE(offset + 10);
    const compSize = cd.readUInt32LE(offset + 20);
    const uncompSize = cd.readUInt32LE(offset + 24);
    const nameLen = cd.readUInt16LE(offset + 28);
    const extraLen = cd.readUInt16LE(offset + 30);
    const commentLen = cd.readUInt16LE(offset + 32);
    const localHeaderOffset = cd.readUInt32LE(offset + 42);
    const name = cd.toString('utf8', offset + 46, offset + 46 + nameLen);
    offset += 46 + nameLen + extraLen + commentLen;
    if (onEntry({ name, method, compSize, uncompSize, localHeaderOffset }) === true) break;
  }
}

// ---------------------------------------------------------------------------
// iOS .ipa inspection
// ---------------------------------------------------------------------------

function parseXmlPlistStrings(xmlText) {
  const result = {};
  const pairRe = /<key>\s*([^<]+?)\s*<\/key>\s*<string>([\s\S]*?)<\/string>/g;
  let match;
  while ((match = pairRe.exec(xmlText)) !== null) {
    const key = unescapeXml(match[1].trim());
    if (!(key in result)) {
      result[key] = unescapeXml(match[2].trim());
    }
  }
  return result;
}

function readBeUint(buf, offset, byteLen) {
  let val = 0;
  for (let i = 0; i < byteLen; i++) {
    val = val * 256 + buf[offset + i];
  }
  return val;
}

function parseBinaryPlist(buf) {
  if (buf.length < 40) throw new Error('Binary plist is truncated.');
  const trailer = buf.subarray(buf.length - 32);
  const offsetIntSize = trailer[6];
  const objectRefSize = trailer[7];
  const numObjects = readBeUint(trailer, 8, 8);
  const topObject = readBeUint(trailer, 16, 8);
  const offsetTableOffset = readBeUint(trailer, 24, 8);
  if (
    offsetIntSize < 1 ||
    offsetIntSize > 8 ||
    objectRefSize < 1 ||
    objectRefSize > 8 ||
    numObjects <= 0 ||
    numObjects > 100000 ||
    offsetTableOffset + numObjects * offsetIntSize > buf.length - 32
  ) {
    throw new Error('Invalid binary plist trailer.');
  }

  const readLength = (markerLow, pos) => {
    if (markerLow !== 0x0f) return { len: markerLow, nextPos: pos };
    if (pos >= buf.length) throw new Error('Truncated binary plist length.');
    const intMarker = buf[pos];
    if ((intMarker & 0xf0) !== 0x10) throw new Error('Invalid binary plist length marker.');
    const byteCount = 1 << (intMarker & 0x0f);
    if (byteCount > 8 || pos + 1 + byteCount > buf.length) throw new Error('Invalid binary plist integer length.');
    return { len: readBeUint(buf, pos + 1, byteCount), nextPos: pos + 1 + byteCount };
  };

  const decodeObject = (objIndex, depth) => {
    if (depth > 16 || objIndex < 0 || objIndex >= numObjects) return null;
    const objOffset = readBeUint(buf, offsetTableOffset + objIndex * offsetIntSize, offsetIntSize);
    if (objOffset < 8 || objOffset >= offsetTableOffset) return null;
    const marker = buf[objOffset];
    const kind = marker & 0xf0;
    const low = marker & 0x0f;
    if (kind === 0x00) {
      if (low === 0x08) return false;
      if (low === 0x09) return true;
      return null;
    }
    if (kind === 0x10) {
      const byteCount = 1 << low;
      if (byteCount > 8 || objOffset + 1 + byteCount > buf.length) return null;
      return readBeUint(buf, objOffset + 1, byteCount);
    }
    if (kind === 0x20) {
      const byteCount = 1 << low;
      if (objOffset + 1 + byteCount > buf.length) return null;
      if (byteCount === 4) return buf.readFloatBE(objOffset + 1);
      if (byteCount === 8) return buf.readDoubleBE(objOffset + 1);
      return null;
    }
    if (kind === 0x50) {
      const { len, nextPos } = readLength(low, objOffset + 1);
      if (nextPos + len > buf.length) return '';
      return buf.subarray(nextPos, nextPos + len).toString('latin1');
    }
    if (kind === 0x60) {
      const { len, nextPos } = readLength(low, objOffset + 1);
      const byteLen = len * 2;
      if (nextPos + byteLen > buf.length) return '';
      let out = '';
      for (let i = 0; i < byteLen; i += 2) {
        out += String.fromCharCode((buf[nextPos + i] << 8) | buf[nextPos + i + 1]);
      }
      return out;
    }
    if (kind === 0xa0) {
      const { len, nextPos } = readLength(low, objOffset + 1);
      if (nextPos + len * objectRefSize > buf.length) return [];
      const arr = [];
      for (let i = 0; i < Math.min(len, 512); i++) {
        const ref = readBeUint(buf, nextPos + i * objectRefSize, objectRefSize);
        arr.push(decodeObject(ref, depth + 1));
      }
      return arr;
    }
    if (kind === 0xd0) {
      const { len, nextPos } = readLength(low, objOffset + 1);
      const refsEnd = nextPos + len * 2 * objectRefSize;
      if (refsEnd > buf.length) return {};
      const dict = {};
      for (let i = 0; i < Math.min(len, 512); i++) {
        const keyRef = readBeUint(buf, nextPos + i * objectRefSize, objectRefSize);
        const valRef = readBeUint(buf, nextPos + (len + i) * objectRefSize, objectRefSize);
        const key = decodeObject(keyRef, depth + 1);
        if (typeof key === 'string') {
          dict[key] = decodeObject(valRef, depth + 1);
        }
      }
      return dict;
    }
    return null;
  };

  const root = decodeObject(topObject, 0);
  if (!root || typeof root !== 'object' || Array.isArray(root)) {
    throw new Error('Binary Info.plist root is not a dictionary.');
  }
  return root;
}

function parseInfoPlistBuffer(buf) {
  const isBinary = buf.length >= 6 && buf.subarray(0, 6).toString('ascii') === 'bplist';
  if (isBinary) {
    if (process.platform === 'darwin') {
      const res = spawnSync('plutil', ['-convert', 'json', '-o', '-', '-'], {
        input: buf,
        encoding: 'utf8',
        timeout: 3000,
      });
      if (res.status === 0 && res.stdout) {
        return JSON.parse(res.stdout);
      }
    }
    return parseBinaryPlist(buf);
  }
  return parseXmlPlistStrings(buf.toString('utf8'));
}

export function inspectIpa(ipaPath, sizeBytes) {
  const fd = fs.openSync(ipaPath, 'r');
  let plistEntry = null;
  let plistBuf = null;
  try {
    const { fileSize, cd } = openZipDirectory(fd, '.ipa');
    iterateCentralDirectory(cd, (entry) => {
      if (/^Payload\/[^/]+\.app\/Info\.plist$/i.test(entry.name)) {
        plistEntry = entry;
        return true;
      }
      return false;
    });
    if (!plistEntry) {
      throw new Error('IPA archive is missing Payload/<App>.app/Info.plist.');
    }
    plistBuf = readZipEntryBuffer(fd, fileSize, plistEntry, MAX_MANIFEST_BYTES);
  } finally {
    fs.closeSync(fd);
  }

  const plist = parseInfoPlistBuffer(plistBuf);
  const bundleId = String(plist.CFBundleIdentifier || '').trim();
  if (!bundleId) {
    throw new Error('IPA Info.plist is missing CFBundleIdentifier.');
  }
  const fallbackName = path.basename(path.dirname(plistEntry.name), '.app');
  const appName = String(plist.CFBundleDisplayName || plist.CFBundleName || fallbackName || 'iOS App').trim();
  const shortVersion = String(plist.CFBundleShortVersionString || '').trim();
  const buildNumber = String(plist.CFBundleVersion || '').trim();
  const bundleVersion = shortVersion || buildNumber || '1.0';
  return {
    platform: 'ios',
    appName,
    identifier: bundleId,
    bundleId,
    shortVersion: shortVersion || bundleVersion,
    buildNumber: buildNumber || bundleVersion,
    bundleVersion,
    versionName: shortVersion || bundleVersion,
    versionCode: buildNumber || bundleVersion,
    abis: [],
    signed: true,
    sizeBytes,
  };
}

// ---------------------------------------------------------------------------
// Android .apk inspection (pure Node.js AXML + resources.arsc + signature)
// ---------------------------------------------------------------------------

function readUtf8Length(buf, offset) {
  const first = buf[offset];
  if ((first & 0x80) !== 0) {
    return { length: ((first & 0x7f) << 8) | buf[offset + 1], nextOffset: offset + 2 };
  }
  return { length: first, nextOffset: offset + 1 };
}

function readUtf16Length(buf, offset) {
  const first = buf.readUInt16LE(offset);
  if ((first & 0x8000) !== 0) {
    return { length: ((first & 0x7fff) << 16) | buf.readUInt16LE(offset + 2), nextOffset: offset + 4 };
  }
  return { length: first, nextOffset: offset + 2 };
}

function parseStringPool(buf, chunkStart, chunkSize) {
  if (chunkStart + 28 > buf.length) return [];
  const headerSize = buf.readUInt16LE(chunkStart + 2);
  const stringCount = buf.readUInt32LE(chunkStart + 8);
  const flags = buf.readUInt32LE(chunkStart + 16);
  const stringsStart = buf.readUInt32LE(chunkStart + 20);
  const isUtf8 = (flags & 0x100) !== 0;

  const offsetsBase = chunkStart + headerSize;
  const dataBase = chunkStart + stringsStart;
  const chunkEnd = Math.min(buf.length, chunkStart + chunkSize);
  const strings = new Array(stringCount);

  for (let i = 0; i < stringCount; i += 1) {
    const offPos = offsetsBase + i * 4;
    if (offPos + 4 > chunkEnd) break;
    const rel = buf.readUInt32LE(offPos);
    const pos = dataBase + rel;
    if (pos >= chunkEnd) {
      strings[i] = '';
      continue;
    }
    try {
      if (isUtf8) {
        const cLen = readUtf8Length(buf, pos);
        const bLen = readUtf8Length(buf, cLen.nextOffset);
        const end = Math.min(chunkEnd, bLen.nextOffset + bLen.length);
        strings[i] = buf.toString('utf8', bLen.nextOffset, end);
      } else {
        const cLen = readUtf16Length(buf, pos);
        const end = Math.min(chunkEnd, cLen.nextOffset + cLen.length * 2);
        strings[i] = buf.toString('utf16le', cLen.nextOffset, end);
      }
    } catch {
      strings[i] = '';
    }
  }
  return strings;
}

export function resolveArscString(arscBuf, resId) {
  if (!arscBuf || arscBuf.length < 12 || !resId) return '';
  if (arscBuf.readUInt16LE(0) !== RES_TABLE_TYPE) return '';

  const targetPkg = (resId >>> 24) & 0xff;
  const targetType = (resId >>> 16) & 0xff;
  const targetEntry = resId & 0xffff;

  const rootHeaderSize = arscBuf.readUInt16LE(2);
  const rootSize = Math.min(arscBuf.length, arscBuf.readUInt32LE(4));
  let globalStrings = [];
  let bestMatch = '';
  let bestScore = -1;

  let pos = rootHeaderSize;
  while (pos + 8 <= rootSize) {
    const type = arscBuf.readUInt16LE(pos);
    const headerSize = arscBuf.readUInt16LE(pos + 2);
    const chunkSize = arscBuf.readUInt32LE(pos + 4);
    if (chunkSize < 8 || pos + chunkSize > rootSize) break;

    if (type === RES_STRING_POOL_TYPE && globalStrings.length === 0) {
      globalStrings = parseStringPool(arscBuf, pos, chunkSize);
    } else if (type === RES_TABLE_PACKAGE_TYPE) {
      const pkgId = arscBuf.readUInt32LE(pos + 8);
      if (pkgId === targetPkg) {
        const pkgEnd = pos + chunkSize;
        let subPos = pos + headerSize;
        while (subPos + 8 <= pkgEnd) {
          const subType = arscBuf.readUInt16LE(subPos);
          const subHeaderSize = arscBuf.readUInt16LE(subPos + 2);
          const subChunkSize = arscBuf.readUInt32LE(subPos + 4);
          if (subChunkSize < 8 || subPos + subChunkSize > pkgEnd) break;

          if (subType === RES_TABLE_TYPE_TYPE && subHeaderSize >= 20) {
            const typeId = arscBuf[subPos + 8];
            const typeFlags = arscBuf[subPos + 9];
            const entryCount = arscBuf.readUInt32LE(subPos + 12);
            const entriesStart = arscBuf.readUInt32LE(subPos + 16);
            const isSparse = (typeFlags & 0x01) !== 0;
            const isOffset16 = (typeFlags & 0x02) !== 0;

            if (typeId === targetType && !isSparse && targetEntry < entryCount) {
              const stride = isOffset16 ? 2 : 4;
              const offsetPos = subPos + subHeaderSize + targetEntry * stride;
              if (offsetPos + stride <= subPos + subChunkSize) {
                const rawRel = isOffset16 ? arscBuf.readUInt16LE(offsetPos) : arscBuf.readUInt32LE(offsetPos);
                const noEntry = isOffset16 ? 0xffff : 0xffffffff;
                if (rawRel !== noEntry) {
                  const entryRel = isOffset16 ? rawRel * 4 : rawRel;
                  const entryPos = subPos + entriesStart + entryRel;
                  if (entryPos + 8 <= subPos + subChunkSize) {
                    const entryWord0 = arscBuf.readUInt16LE(entryPos);
                    const entryFlags = arscBuf.readUInt16LE(entryPos + 2);
                    const isCompact = (entryFlags & 0x08) !== 0;
                    const isComplex = !isCompact && (entryFlags & 0x01) !== 0;
                    let dataType = 0;
                    let data = 0;
                    if (isCompact) {
                      dataType = (entryFlags >>> 8) & 0xff;
                      data = arscBuf.readUInt32LE(entryPos + 4);
                    } else if (!isComplex && entryPos + entryWord0 + 8 <= subPos + subChunkSize) {
                      const valPos = entryPos + entryWord0;
                      dataType = arscBuf[valPos + 3];
                      data = arscBuf.readUInt32LE(valPos + 4);
                    }
                    if (dataType === TYPE_STRING && data < globalStrings.length && globalStrings[data]) {
                      let score = 1;
                      if (subHeaderSize >= 32) {
                        const lang0 = arscBuf[subPos + 28];
                        const lang1 = arscBuf[subPos + 29];
                        const country0 = arscBuf[subPos + 30];
                        const country1 = arscBuf[subPos + 31];
                        if (lang0 === 0 && lang1 === 0 && country0 === 0 && country1 === 0) score = 10;
                        else if (lang0 === 0x65 && lang1 === 0x6e) score = 5;
                      }
                      if (score > bestScore) {
                        bestScore = score;
                        bestMatch = globalStrings[data];
                      }
                    }
                  }
                }
              }
            }
          }
          subPos += subChunkSize;
        }
      }
    }
    pos += chunkSize;
  }

  return bestMatch;
}

export function parseBinaryAndroidManifest(buf, arscBuf = null) {
  if (!buf || buf.length < 8 || buf.readUInt16LE(0) !== RES_XML_TYPE) return null;
  const headerSize = buf.readUInt16LE(2);
  const totalSize = Math.min(buf.length, buf.readUInt32LE(4));
  let strings = [];
  let resourceIds = [];

  const out = {
    packageName: '',
    versionName: '',
    versionCode: '',
    appName: '',
    labelResId: 0,
    minSdk: '',
    targetSdk: '',
  };

  let pos = headerSize;
  while (pos + 8 <= totalSize) {
    const chunkType = buf.readUInt16LE(pos);
    const chunkHeaderSize = buf.readUInt16LE(pos + 2);
    const chunkSize = buf.readUInt32LE(pos + 4);
    if (chunkSize < 8 || pos + chunkSize > totalSize) break;

    if (chunkType === RES_STRING_POOL_TYPE) {
      strings = parseStringPool(buf, pos, chunkSize);
    } else if (chunkType === RES_XML_RESOURCE_MAP_TYPE) {
      const count = Math.floor((chunkSize - chunkHeaderSize) / 4);
      resourceIds = new Array(count);
      for (let i = 0; i < count; i += 1) {
        resourceIds[i] = buf.readUInt32LE(pos + chunkHeaderSize + i * 4);
      }
    } else if (chunkType === RES_XML_START_ELEMENT_TYPE && pos + chunkHeaderSize + 20 <= pos + chunkSize) {
      const extStart = pos + chunkHeaderSize;
      const nameIdx = buf.readInt32LE(extStart + 4);
      const attrStart = buf.readUInt16LE(extStart + 8);
      const attrSize = buf.readUInt16LE(extStart + 10);
      const attrCount = buf.readUInt16LE(extStart + 12);
      const elemName = nameIdx >= 0 && nameIdx < strings.length ? strings[nameIdx] : '';
      const attrsBase = extStart + attrStart;

      if ((elemName === 'manifest' || elemName === 'application' || elemName === 'uses-sdk') && attrSize >= 20) {
        for (let i = 0; i < attrCount; i += 1) {
          const aPos = attrsBase + i * attrSize;
          if (aPos + 20 > pos + chunkSize) break;
          const attrNameIdx = buf.readInt32LE(aPos + 4);
          const rawValueIdx = buf.readInt32LE(aPos + 8);
          const dataType = buf[aPos + 15];
          const data = buf.readUInt32LE(aPos + 16);

          const attrName = attrNameIdx >= 0 && attrNameIdx < strings.length ? strings[attrNameIdx] : '';
          const attrResId = attrNameIdx >= 0 && attrNameIdx < resourceIds.length ? resourceIds[attrNameIdx] : 0;

          const stringVal = () => {
            if (dataType === TYPE_STRING && data < strings.length) return strings[data] || '';
            if (rawValueIdx >= 0 && rawValueIdx < strings.length) return strings[rawValueIdx] || '';
            if (dataType === TYPE_INT_DEC) return String(data | 0);
            if (dataType === TYPE_INT_HEX) return String(data);
            return '';
          };

          if (elemName === 'manifest') {
            if (attrName === 'package' && !out.packageName) {
              out.packageName = stringVal().trim();
            } else if ((attrName === 'versionName' || attrResId === ATTR_RES_VERSION_NAME) && !out.versionName) {
              out.versionName =
                dataType === TYPE_REFERENCE && arscBuf ? resolveArscString(arscBuf, data).trim() : stringVal().trim();
            } else if ((attrName === 'versionCode' || attrResId === ATTR_RES_VERSION_CODE) && !out.versionCode) {
              out.versionCode = stringVal().trim();
            }
          } else if (elemName === 'application') {
            if ((attrName === 'label' || attrResId === ATTR_RES_LABEL) && !out.appName) {
              if (dataType === TYPE_REFERENCE) {
                out.labelResId = data;
                if (arscBuf) out.appName = resolveArscString(arscBuf, data).trim();
              } else {
                out.appName = stringVal().trim();
              }
            }
          } else if (elemName === 'uses-sdk') {
            if ((attrName === 'minSdkVersion' || attrResId === ATTR_RES_MIN_SDK) && !out.minSdk) {
              out.minSdk = stringVal().trim();
            } else if ((attrName === 'targetSdkVersion' || attrResId === ATTR_RES_TARGET_SDK) && !out.targetSdk) {
              out.targetSdk = stringVal().trim();
            }
          }
        }
      }
    }

    pos += chunkSize;
  }

  return out;
}

function extractXmlTagAttr(xmlText, tagName, attrNames) {
  const tagRe = new RegExp(`<${tagName}\\b([^>]*)>`, 'i');
  const tagMatch = xmlText.match(tagRe);
  if (!tagMatch) return '';
  const attrs = tagMatch[1];
  for (const attr of attrNames) {
    const escaped = attr.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = new RegExp(`(?:^|\\s)${escaped}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`, 'i');
    const m = attrs.match(re);
    if (m) return unescapeXml((m[1] ?? m[2] ?? '').trim());
  }
  return '';
}

export function parsePlainAndroidManifest(xmlText) {
  return {
    packageName: extractXmlTagAttr(xmlText, 'manifest', ['package']),
    versionName: extractXmlTagAttr(xmlText, 'manifest', ['android:versionName', 'versionName']),
    versionCode: extractXmlTagAttr(xmlText, 'manifest', ['android:versionCode', 'versionCode']),
    appName: extractXmlTagAttr(xmlText, 'application', ['android:label', 'label']),
    minSdk: extractXmlTagAttr(xmlText, 'uses-sdk', ['android:minSdkVersion', 'minSdkVersion']),
    targetSdk: extractXmlTagAttr(xmlText, 'uses-sdk', ['android:targetSdkVersion', 'targetSdkVersion']),
  };
}

export function inspectApk(apkPath, sizeBytes) {
  const fd = fs.openSync(apkPath, 'r');
  let manifestBuf = null;
  let arscBuf = null;
  const abis = new Set();
  let v1Signed = false;
  let v2Signed = false;

  try {
    const { fileSize, cdOffset, cd } = openZipDirectory(fd, '.apk');
    if (cdOffset >= 32) {
      const magicBuf = Buffer.alloc(16);
      fs.readSync(fd, magicBuf, 0, 16, cdOffset - 16);
      v2Signed = magicBuf.equals(APK_SIG_BLOCK_MAGIC);
    }

    let manifestEntry = null;
    let arscEntry = null;
    iterateCentralDirectory(cd, (entry) => {
      if (entry.name === 'AndroidManifest.xml') manifestEntry = entry;
      else if (entry.name === 'resources.arsc') arscEntry = entry;
      else if (/^META-INF\/[^/]+\.(RSA|DSA|EC)$/i.test(entry.name)) v1Signed = true;
      else {
        const abiMatch = entry.name.match(/^lib\/([^/]+)\/[^/]+\.so$/);
        if (abiMatch) abis.add(abiMatch[1]);
      }
      return false;
    });

    if (!manifestEntry) {
      throw new Error('APK archive is missing AndroidManifest.xml.');
    }
    manifestBuf = readZipEntryBuffer(fd, fileSize, manifestEntry, MAX_MANIFEST_BYTES);
    if (arscEntry) {
      try {
        arscBuf = readZipEntryBuffer(fd, fileSize, arscEntry, MAX_ARSC_BYTES);
      } catch {
        arscBuf = null;
      }
    }
  } finally {
    fs.closeSync(fd);
  }

  let parsed = null;
  if (manifestBuf && manifestBuf.length >= 8 && manifestBuf.readUInt16LE(0) === RES_XML_TYPE) {
    parsed = parseBinaryAndroidManifest(manifestBuf, arscBuf);
  } else if (manifestBuf) {
    const text = manifestBuf.toString('utf8');
    if (text.includes('<manifest')) parsed = parsePlainAndroidManifest(text);
  }

  if (!parsed || !parsed.packageName) {
    throw new Error('APK AndroidManifest.xml is missing a package identifier.');
  }

  const fileFallback = path.basename(apkPath, path.extname(apkPath));
  const pkgFallback = parsed.packageName.split('.').filter(Boolean).pop() || 'Android App';
  const cleanLabel = parsed.appName && !parsed.appName.startsWith('@') ? parsed.appName : '';
  const appName = cleanLabel || fileFallback || pkgFallback;
  const versionName = parsed.versionName || parsed.versionCode || '1.0';
  const versionCode = parsed.versionCode || versionName;

  return {
    platform: 'android',
    appName,
    identifier: parsed.packageName,
    packageName: parsed.packageName,
    bundleId: parsed.packageName,
    versionName,
    versionCode,
    shortVersion: versionName,
    buildNumber: versionCode,
    minSdk: parsed.minSdk || '',
    targetSdk: parsed.targetSdk || '',
    abis: Array.from(abis).sort(),
    signed: v1Signed || v2Signed,
    sizeBytes,
  };
}

export function inspectPackage(filePath, sizeBytes) {
  const lower = String(filePath || '').toLowerCase();
  if (lower.endsWith('.ipa')) return inspectIpa(filePath, sizeBytes);
  if (lower.endsWith('.apk')) return inspectApk(filePath, sizeBytes);
  throw new Error(`Unsupported package extension (expected .ipa or .apk): ${filePath}`);
}

// ---------------------------------------------------------------------------
// OTA Manifest & Mobile Install Pages
// ---------------------------------------------------------------------------

export function buildManifestPlist(meta, ipaUrl) {
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    '<dict>',
    '  <key>items</key>',
    '  <array>',
    '    <dict>',
    '      <key>assets</key>',
    '      <array>',
    '        <dict>',
    '          <key>kind</key>',
    '          <string>software-package</string>',
    '          <key>url</key>',
    `          <string>${escapeXml(ipaUrl)}</string>`,
    '        </dict>',
    '      </array>',
    '      <key>metadata</key>',
    '      <dict>',
    '        <key>bundle-identifier</key>',
    `        <string>${escapeXml(meta.bundleId)}</string>`,
    '        <key>bundle-version</key>',
    `        <string>${escapeXml(meta.bundleVersion || meta.versionName)}</string>`,
    '        <key>kind</key>',
    '        <string>software</string>',
    '        <key>title</key>',
    `        <string>${escapeXml(meta.appName)}</string>`,
    '      </dict>',
    '    </dict>',
    '  </array>',
    '</dict>',
    '</plist>',
    '',
  ].join('\n');
}

export function buildInstallPage(meta, { manifestUrl = '', apkUrl = '' }, share) {
  const isAndroid = meta.platform === 'android';
  const versionLine =
    meta.versionCode && meta.versionCode !== meta.versionName
      ? `${meta.versionName} (${meta.versionCode})`
      : meta.versionName;
  const accent = isAndroid ? '#16a34a' : '#0071e3';
  const href = isAndroid
    ? apkUrl
    : `itms-services://?action=download-manifest&url=${encodeURIComponent(manifestUrl)}`;
  const downloadAttr = isAndroid
    ? ` download="${escapeHtml(`${meta.appName.replace(/[^a-zA-Z0-9._-]/g, '_')}.apk`)}"`
    : '';
  const ctaLabel = isAndroid ? 'Download &amp; Install APK' : 'Install on this Device';
  const abisHtml =
    isAndroid && Array.isArray(meta.abis) && meta.abis.length > 0
      ? `<div class="chips">${meta.abis.map((a) => `<span class="chip">${escapeHtml(a)}</span>`).join('')}</div>`
      : '';
  const unsignedHtml =
    isAndroid && meta.signed === false
      ? '<div class="warn">This APK does not appear to be signed. Android requires a signed APK before installing.</div>'
      : '';
  const noteHtml = isAndroid
    ? `Tap <strong>Download &amp; Install APK</strong>, then open the downloaded file from your browser or notification bar. If prompted by Android, allow <strong>Install unknown apps</strong> for your browser. Link expires at ${escapeHtml(new Date(share.expiresAt).toLocaleTimeString())}.`
    : `Tap <strong>Install on this Device</strong> in Safari, confirm the iOS prompt, then return to the Home Screen. Development builds require Developer Mode and a provisioning profile containing this device's UDID. Link expires at ${escapeHtml(new Date(share.expiresAt).toLocaleTimeString())}.`;

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Install ${escapeHtml(meta.appName)}</title>
  <style>
    :root { color-scheme: light dark; }
    body {
      margin: 0;
      min-height: 100vh;
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 24px;
      font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", Roboto, "Segoe UI", sans-serif;
      background: #f5f5f7;
      color: #1d1d1f;
    }
    @media (prefers-color-scheme: dark) {
      body { background: #111214; color: #f5f5f7; }
      .card { background: #1c1d21; border-color: #2c2e35; }
      .meta { color: #a1a1aa; }
      .chip { background: #26282e; border-color: #353840; color: #d4d4d8; }
      .note { background: #26282e; color: #d4d4d8; }
    }
    .card {
      width: 100%;
      max-width: 390px;
      background: #ffffff;
      border: 1px solid #e5e5ea;
      border-radius: 18px;
      padding: 24px;
      box-sizing: border-box;
      display: flex;
      flex-direction: column;
      gap: 14px;
    }
    .head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
    h1 { margin: 0; font-size: 22px; line-height: 1.25; }
    .badge {
      font-size: 11px;
      font-weight: 600;
      padding: 3px 8px;
      border-radius: 999px;
      background: ${accent};
      color: #ffffff;
      flex-shrink: 0;
    }
    .meta { font-size: 13px; color: #6e6e73; line-height: 1.5; word-break: break-word; }
    .chips { display: flex; flex-wrap: wrap; gap: 6px; }
    .chip {
      font-size: 11px;
      font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
      padding: 2px 8px;
      border-radius: 999px;
      background: #f2f2f7;
      border: 1px solid #e5e5ea;
      color: #3a3a3c;
    }
    .btn {
      display: block;
      text-align: center;
      text-decoration: none;
      background: ${accent};
      color: #ffffff;
      font-weight: 600;
      font-size: 16px;
      padding: 14px 18px;
      border-radius: 12px;
    }
    .warn {
      font-size: 12.5px;
      line-height: 1.45;
      padding: 10px 12px;
      border-radius: 10px;
      background: rgba(245, 158, 11, 0.14);
      border: 1px solid rgba(245, 158, 11, 0.35);
      color: #b45309;
    }
    @media (prefers-color-scheme: dark) {
      .warn { color: #fbbf24; }
    }
    .note {
      font-size: 12.5px;
      line-height: 1.45;
      padding: 12px;
      border-radius: 10px;
      background: #f2f2f7;
      color: #3a3a3c;
    }
  </style>
</head>
<body>
  <main class="card">
    <div class="head">
      <h1>${escapeHtml(meta.appName)}</h1>
      <span class="badge">${isAndroid ? 'Android' : 'iOS'}</span>
    </div>
    <div class="meta">
      Version ${escapeHtml(versionLine)}<br>
      ${escapeHtml(meta.identifier)}<br>
      ${escapeHtml(formatBytes(meta.sizeBytes))}
    </div>
    ${abisHtml}
    ${unsignedHtml}
    <a class="btn" href="${escapeHtml(href)}"${downloadAttr}>${ctaLabel}</a>
    <div class="note">${noteHtml}</div>
  </main>
</body>
</html>
`;
}
