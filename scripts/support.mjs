import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { QRCodeSVG } from 'qrcode.react';

// https://docs.ton.org/foundations/addresses/formats
function checkTon(address) {
  if (!/^[UE]Q[\w-]{46}$/.test(address)) throw new Error('Invalid TON mainnet address');
  const bytes = Buffer.from(address, 'base64url');
  if (bytes[1] !== 0 || bytes.subarray(2, 34).every(byte => byte === 0)) {
    throw new Error('Expected a TON basechain wallet, not a burn address');
  }
  // CRC-16/XMODEM over the tag, workchain and account ID.
  let crc = 0;
  for (const byte of bytes.subarray(0, 34)) {
    crc ^= byte << 8;
    for (let bit = 0; bit < 8; bit++) {
      crc = ((crc << 1) ^ (crc & 0x8000 ? 0x1021 : 0)) & 0xffff;
    }
  }
  if (crc !== bytes.readUInt16BE(34)) throw new Error('Invalid TON checksum in SUPPORT.md');
}

function checkTron(address) {
  if (!/^T[1-9A-HJ-NP-Za-km-z]{33}$/.test(address)) throw new Error('Invalid TRON address');
  const alphabet = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
  let value = 0n;
  for (const char of address) value = value * 58n + BigInt(alphabet.indexOf(char));
  const bytes = Buffer.from(value.toString(16).padStart(50, '0'), 'hex');
  if (bytes.length !== 25 || bytes[0] !== 0x41 || bytes.subarray(1, 21).every(byte => byte === 0)) {
    throw new Error('Expected a TRON wallet address');
  }
  const sha256 = data => createHash('sha256').update(data).digest();
  const checksum = sha256(sha256(bytes.subarray(0, 21))).subarray(0, 4);
  if (!bytes.subarray(21).equals(checksum)) throw new Error('Invalid TRON checksum in SUPPORT.md');
}

// The support page is the single source for the app and both offline QR codes.
export function supportAddresses(markdown) {
  const page = markdown.replaceAll('\r\n', '\n');
  const blocks = [...page.matchAll(/^### (.+)\n\n```text\n(\S+)\n```\n\n!\[USDT · \1\]\(assets\/support-(\w+)\.svg\)$/gm)];
  if (blocks.length !== 2 || blocks[0][1] !== 'TON' || blocks[0][3] !== 'ton' ||
      blocks[1][1] !== 'TRON (TRC-20)' || blocks[1][3] !== 'tron' || page.split('```').length !== 5) {
    throw new Error('Expected one TON and one TRON address with matching QR codes in SUPPORT.md');
  }
  const TON = blocks[0][2], TRON = blocks[1][2];
  checkTon(TON);
  checkTron(TRON);
  return { TON, TRON };
}

export function loadSupport({ generate = false } = {}) {
  const addresses = supportAddresses(readFileSync(new URL('../SUPPORT.md', import.meta.url), 'utf8'));
  for (const [network, value] of Object.entries(addresses)) {
    const file = new URL(`../assets/support-${network.toLowerCase()}.svg`, import.meta.url);
    const svg = renderToStaticMarkup(createElement(QRCodeSVG, {
      xmlns: 'http://www.w3.org/2000/svg', value, size: 185, marginSize: 4, level: 'M',
    }));
    if (generate) writeFileSync(file, `${svg}\n`);
    else if (readFileSync(file, 'utf8').trim() !== svg) {
      throw new Error(`Stale ${network} QR code. Run npm run support:qr`);
    }
  }
  return addresses;
}
