import { sha256 } from '@noble/hashes/sha256';
import { keccak_256 } from '@noble/hashes/sha3';
import { base58, base58check, bech32 } from '@scure/base';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { QRCodeSVG } from 'qrcode.react';

// Only the public donation page belongs in the app. No checkout credentials.
export const cloudTipsUrl = 'https://pay.cloudtips.ru/p/b567c604';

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

function checkEvm(address) {
  if (!/^0x[0-9a-fA-F]{40}$/.test(address)) throw new Error('Invalid EVM address');
  const lower = address.slice(2).toLowerCase();
  const hash = Buffer.from(keccak_256(lower)).toString('hex');
  const checksum = lower.replace(/[a-f]/g, (char, i) => parseInt(hash[i], 16) >= 8 ? char.toUpperCase() : char);
  if (address !== `0x${checksum}` || /^0+$/.test(lower)) throw new Error('Invalid EIP-55 checksum');
}

const checks = {
  ton: checkTon,
  tron(address) {
    const bytes = base58check(sha256).decode(address);
    if (bytes.length !== 21 || bytes[0] !== 0x41 || !bytes.slice(1).some(Boolean)) throw new Error('Invalid TRON address');
  },
  ethereum: checkEvm,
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
  tron: { label: 'TRON (TRC-20)', address: 'TK97C8AiVXakVzGLcu5eNF2WTn8sTdoQHe' },
  ethereum: { label: 'Ethereum (ERC-20)', address: '0x602FC87159A2EC51e462062523864f6a03240CF8' },
  litecoin: { label: 'Litecoin', address: 'ltc1q50jrezeg5tat5nlkqjpnfj4yemp46mn9a8ud87' },
  solana: { label: 'Solana', address: 'CNQS8kMewhDPiEuXFVJQbJRNVrErpPWvzEJw7HjR5B8Z' },
};
const options = [
  // Only expose asset/network pairs with a confirmed xRocket deposit minimum.
  ['USDT', 'ton', '0.1'], ['TRX', 'tron', '0.1'], ['ETH', 'ethereum', '0.000001'],
  ['LTC', 'litecoin', '0.01'], ['SOL', 'solana', '0.001'], ['GRAM', 'ton', '0.01'],
].map(([asset, network, minimum]) => ({ asset, network, minimum, ...wallets[network] }));

export function loadSupport({ generate = false } = {}) {
  if (!/^https:\/\/pay\.cloudtips\.ru\/p\/[a-z0-9]{8}$/.test(cloudTipsUrl)) {
    throw new Error('Expected a public CloudTips payment page');
  }
  const funding = readFileSync(new URL('../.github/FUNDING.yml', import.meta.url), 'utf8');
  if (!funding.includes(JSON.stringify(cloudTipsUrl))) throw new Error('Check CloudTips link in FUNDING.yml');
  const capabilitiesDir = new URL('../src-tauri/capabilities/', import.meta.url);
  const capabilities = readdirSync(capabilitiesDir).filter(file => file.endsWith('.json'))
    .map(file => JSON.parse(readFileSync(new URL(file, capabilitiesDir), 'utf8')));
  for (const platform of ['windows', 'linux', 'macOS']) {
    const allowed = capabilities.some(capability =>
      (!capability.platforms || capability.platforms.includes(platform)) &&
      capability.windows?.includes('main') &&
      capability.permissions?.some(permission => permission.identifier === 'opener:allow-open-url' &&
        permission.allow?.some(scope => scope.url === cloudTipsUrl)));
    if (!allowed) throw new Error(`Missing CloudTips opener permission for ${platform}`);
  }
  for (const [network, {address}] of Object.entries(wallets)) checks[network](address);
  const page = new URL('../SUPPORT.md', import.meta.url);
  const source = readFileSync(page, 'utf8').replaceAll('\r\n', '\n');
  if (!source.includes(`](${cloudTipsUrl})`)) throw new Error('Check CloudTips link in SUPPORT.md');
  const section = /<!-- xRocket -->[\s\S]*?<!-- \/xRocket -->/;
  if (!section.test(source)) throw new Error('Missing xRocket section in SUPPORT.md');
  const blocks = options.map(({asset, label, minimum, address, network}) =>
    `### ${asset} · ${label}\n\nМинимум / Minimum **${minimum} ${asset}**\n\n` +
    `\`\`\`text\n${address}\n\`\`\`\n\n![${asset} · ${label}](assets/support-${network}.svg)`);
  const updated = source.replace(section, ['<!-- xRocket -->', ...blocks, '<!-- /xRocket -->'].join('\n\n'));
  if (generate) writeFileSync(page, updated);
  else if (updated !== source) throw new Error('Stale SUPPORT.md. Run npm run support:qr');
  const codes = { ...wallets, cloudtips: { address: cloudTipsUrl } };
  for (const [network, {address: value}] of Object.entries(codes)) {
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
