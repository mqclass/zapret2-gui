// Check the shared wire declarations against both Rust platforms, without
// requiring a cross-compiler or running a real service during frontend builds.
import { readFileSync } from 'node:fs';
import ts from 'typescript';

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const source = ts.createSourceFile('index.ts', read('src/types/index.ts'), ts.ScriptTarget.Latest, true);
const names = { DoctorStep: 'DoctorStepResult', DnsProvider: 'DnsProviderInfo' };
const types = { String: 'string', PathBuf: 'string', bool: 'boolean', usize: 'number',
  'serde_json::Value': 'unknown', NodeVerdict: 'YoutubeNodeVerdict', DoctorStepResult: 'DoctorStep',
  DnsProviderInfo: 'DnsProvider', AppSplitMode: 'string', DnsScope: 'string', MediaRoute: 'string' };
function wireType(raw) {
  const name = raw.replace(/crate::[\w:]+::(\w+)$/, '$1');
  if (/^[uif]\d+$/.test(name)) return 'number';
  const generic = /^(Option|Vec)<(.+)>$/.exec(name);
  if (generic) return wireType(generic[2]) + (generic[1] === 'Option' ? '|null' : '[]');
  if (name === 'HashMap<String, TransportConfig>') return 'Record<string,TransportConfig>';
  return types[name] ?? name;
}

const errors = [];
let checked = 0;
for (const platform of ['windows', 'linux']) {
  const files = ['commands', 'engine/probes', 'engine/supervisor', 'engine/tgproxy', 'engine/transport',
    'engine/youtube_probe', 'engine/youtube_assets', 'engine/block_classifier', 'engine/speedtest',
    'platform/mod', 'platform/windivert_common', ...['settings', 'updater', 'doctor', 'dns', 'lists', 'process', 'smart_hosts', 'conflicts']
      .map(name => `platform/${platform}/${name}`)];
  const rust = files.map(file => read(`src-tauri/src/${file}.rs`)).join('\n');
  const structs = new Map(Array.from(rust.matchAll(/^pub struct (\w+) \{([\s\S]*?)^\}/gm), m => [m[1], m[2]]));
  for (const declaration of source.statements.filter(ts.isInterfaceDeclaration)) {
    const name = declaration.name.text;
    const body = structs.get(names[name] ?? name);
    if (!body) throw new Error(`No Rust struct for ${platform} ${name}`);
    const fields = new Map(Array.from(body.matchAll(/^\s*pub (\w+): (.+?),\s*(?:\/\/.*)?$/gm), m => [m[1], m[2]]));
    for (const member of declaration.members) {
      const key = member.name.getText(source);
      if (name === 'LogEntry' && key === 'id') continue; // Assigned by React.
      if (platform === 'linux' && name === 'ZapretBinaries' && key === 'monkey_mode') continue;
      const raw = fields.get(key);
      const label = `${platform} ${name}.${key}`;
      if (!raw) { errors.push(`${label} missing from Rust`); continue; }
      fields.delete(key);
      const expected = wireType(raw);
      const actual = member.type.getText(source).replace(/\s/g, '');
      // Rust uses strings for several finite sets of values, e.g. strategy categories.
      const union = actual.split('|').every(t => t === 'string' || /^['"][^'"]+['"]$/.test(t));
      if (actual !== expected && !(expected === 'string' && union)) {
        errors.push(`${label} expects ${expected}, got ${actual}`);
      }
      checked++;
    }
    for (const key of fields.keys()) errors.push(`${platform} ${name}.${key} missing from TypeScript`);
  }
}
if (errors.length) throw new Error(errors.join('\n'));
console.log(`IPC declarations match (${checked} field checks across Windows and Linux)`);
