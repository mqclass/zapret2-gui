import { sha256 } from '@noble/hashes/sha256';
import { keccak_256 } from '@noble/hashes/sha3';
import { base58, base58check, bech32 } from '@scure/base';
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
  if (crc !== bytes.readUInt16BE(34)) throw new Error('Invalid TON address checksum');
}

function checkEthereum(address) {
  if (!/^0x[0-9a-fA-F]{40}$/.test(address)) throw new Error('Invalid Ethereum address');
  const lower = address.slice(2).toLowerCase();
  const hash = Buffer.from(keccak_256(lower)).toString('hex');
  const checksum = lower.replace(/[a-f]/g, (char, i) => parseInt(hash[i], 16) >= 8 ? char.toUpperCase() : char);
  if (address !== `0x${checksum}` || /^0+$/.test(lower)) throw new Error('Invalid Ethereum EIP-55 checksum');
}

const checks = {
  ton: checkTon,
  tron(address) {
    const bytes = base58check(sha256).decode(address);
    if (bytes.length !== 21 || bytes[0] !== 0x41 || !bytes.slice(1).some(Boolean)) throw new Error('Invalid TRON address');
  },
  ethereum: checkEthereum,
  litecoin(address) {
    const { prefix, words } = bech32.decode(address);
    if (prefix !== 'ltc' || words[0] !== 0 || ![20, 32].includes(bech32.fromWords(words.slice(1)).length)) {
      throw new Error('Invalid Litecoin SegWit v0 address');
    }
  },
  solana(address) {
    const bytes = base58.decode(address);
    if (bytes.length !== 32 || !bytes.some(Boolean)) throw new Error('Invalid Solana public key');
  },
};

// One receiving address per network. The support page, QR codes and app all use this data.
const wallets = {
  ton: { label: 'TON', address: 'UQDOaRou4ziJICX4UO-lmH_x4kuIle1524pUgJmjjjEq5xsN' },
  tron: { label: 'TRON (TRC-20)', address: 'TXHXm2c5938rhQNJ5TBkn6QvypFCJBrqCP' },
  ethereum: { label: 'Ethereum (ERC-20)', address: '0x0c35813BBc447355d4Ed457E0fA2c315f2a13fED' },
  litecoin: { label: 'Litecoin', address: 'ltc1q50jrezeg5tat5nlkqjpnfj4yemp46mn9a8ud87' },
  solana: { label: 'Solana', address: '8eGn8HHJCEiF1dEp4qwzyAv8T8H1cQiorapVGcDW14g' },
};
const options = [
  ['USDT', 'ton', '0.1'], ['USDT', 'tron', '0.1'], ['USDT', 'ethereum', '0.1'],
  ['LTC', 'litecoin', '0.01'], ['SOL', 'solana', '0.001'], ['GRAM', 'ton', '0.01'],
].map(([asset, network, minimum]) => ({ asset, network, minimum, ...wallets[network] }));

export function loadSupport({ generate = false } = {}) {
  for (const [network, {address}] of Object.entries(wallets)) checks[network](address);
  const page = new URL('../SUPPORT.md', import.meta.url);
  const source = readFileSync(page, 'utf8').replaceAll('\r\n', '\n');
  const section = /<!-- xRocket -->[\s\S]*?<!-- \/xRocket -->/;
  if (!section.test(source)) throw new Error('Missing xRocket section in SUPPORT.md');
  const blocks = options.map(({asset, label, minimum, address, network}) =>
    `### ${asset} · ${label}\n\nМинимум / Minimum **${minimum} ${asset}**\n\n` +
    `\`\`\`text\n${address}\n\`\`\`\n\n![${asset} · ${label}](assets/support-${network}.svg)`);
  const updated = source.replace(section, ['<!-- xRocket -->', ...blocks, '<!-- /xRocket -->'].join('\n\n'));
  if (generate) writeFileSync(page, updated);
  else if (updated !== source) throw new Error('Stale SUPPORT.md. Run npm run support:qr');
  for (const [network, {address: value}] of Object.entries(wallets)) {
    const file = new URL(`../assets/support-${network}.svg`, import.meta.url);
    const svg = renderToStaticMarkup(createElement(QRCodeSVG, {
      xmlns: 'http://www.w3.org/2000/svg', value, size: 185, marginSize: 4, level: 'M',
    }));
    if (generate) writeFileSync(file, `${svg}\n`);
    else if (readFileSync(file, 'utf8').trim() !== svg) {
      throw new Error(`Stale ${network} QR code. Run npm run support:qr`);
    }
  }
  return options;
}
