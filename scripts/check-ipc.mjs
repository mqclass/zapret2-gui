// Check the shared wire declarations against both Rust platforms, without
// requiring a cross-compiler or running a real service during frontend builds.
import { readFileSync } from 'node:fs';
import ts from 'typescript';

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const source = ts.createSourceFile('index.ts', read('src/types/index.ts'), ts.ScriptTarget.Latest, true);
const names = { DoctorStep: 'DoctorStepResult', DnsProvider: 'DnsProviderInfo', YoutubeNodeVerdict: 'NodeVerdict' };
const types = { String: 'string', PathBuf: 'string', bool: 'boolean', usize: 'number',
  'serde_json::Value': 'unknown', NodeVerdict: 'YoutubeNodeVerdict', DoctorStepResult: 'DoctorStep',
  DnsProviderInfo: 'DnsProvider' };
function wireType(raw) {
  const name = raw.replace(/crate::[\w:]+::(\w+)$/, '$1');
  if (/^[uif]\d+$/.test(name)) return 'number';
  const generic = /^(Option|Vec)<(.+)>$/.exec(name);
  if (generic) return wireType(generic[2]) + (generic[1] === 'Option' ? '|null' : '[]');
  if (name === 'HashMap<String, TransportConfig>') return 'Record<string,TransportConfig>';
  if (name === 'BTreeMap<String, String>') return 'Record<string,string>';
  return types[name] ?? name;
}

const errors = [];
let checked = 0;
let enumChecks = 0;

// Matching type names alone won't catch a renamed or missing wire value.
// Support unit enums only and fail explicitly on unfamiliar Serde attributes.
function checkEnum(label, declaration, actual) {
  if (!declaration) throw new Error(`Missing Rust enum or rename_all for ${label}`);
  const [, casing, , body] = declaration;
  const variants = body.replace(/\/\/[^\n]*/g, '').replace(/#\[default\]/g, '')
    .split(',').map(v => v.trim()).filter(Boolean);
  if (!variants.length || variants.some(v => !/^[A-Z]\w*$/.test(v))) {
    throw new Error(`Unsupported Rust variant or attribute in ${label}`);
  }
  const expected = variants.map(v => (casing === 'snake_case' ? v.replace(/\B[A-Z]/g, '_$&') : v).toLowerCase());
  expected.sort();
  actual.sort();
  if (expected.length !== actual.length || expected.some((v, index) => v !== actual[index])) {
    errors.push(`${label} expects ${expected.join(', ')}, got ${actual.join(', ')}`);
  }
  enumChecks++;
}

function literalValues(type) {
  return (ts.isUnionTypeNode(type) ? type.types : [type]).map(node =>
    ts.isLiteralTypeNode(node) && ts.isStringLiteral(node.literal) ? node.literal.text : `<${node.getText(source)}>`);
}

const history = ts.createSourceFile('probeHistory.ts', read('src/utils/probeHistory.ts'), ts.ScriptTarget.Latest);
const targetList = history.statements.filter(ts.isVariableStatement).flatMap(s => s.declarationList.declarations)
  .find(d => ts.isIdentifier(d.name) && d.name.text === 'targets')?.initializer;
const targets = targetList && ts.isAsExpression(targetList) ? targetList.expression : targetList;
if (!targets || !ts.isArrayLiteralExpression(targets) || !targets.elements.every(ts.isStringLiteral)) {
  throw new Error('Expected a literal list of probe targets');
}

for (const platform of ['windows', 'linux']) {
  const files = ['commands', 'dns_check', 'network', 'engine/probes', 'engine/roblox', 'engine/supervisor', 'engine/tgproxy', 'engine/transport',
    'engine/youtube_probe', 'engine/youtube_assets', 'engine/block_classifier', 'engine/speedtest',
    'platform/mod', 'platform/windivert_common', ...['settings', 'updater', 'doctor', 'dns', 'lists', 'process', 'smart_hosts', 'conflicts']
      .map(name => `platform/${platform}/${name}`)];
  const rust = files.map(file => read(`src-tauri/src/${file}.rs`)).join('\n');
  const structs = new Map(Array.from(rust.matchAll(/^pub struct (\w+) \{([\s\S]*?)^\}/gm), m => [m[1], m[2]]));
  const enums = new Map(Array.from(rust.matchAll(/^#\[serde\(rename_all = "(lowercase|snake_case)"\)\]\s*pub enum (\w+) \{([\s\S]*?)^\}/gm), m => [m[2], m]));
  for (const name of ['DnsProtocol', 'EconomyMode', 'SupervisorState', 'CaptureState', 'ProbeStatus', 'RobloxCheckStatus', 'SplitTunnelMode', 'YoutubeNodeVerdict', 'VideoStatus', 'AssetVerdict', 'DiagnosisClass', 'ClassifierStage']) {
    const declaration = source.statements.find(s => ts.isTypeAliasDeclaration(s) && s.name.text === name);
    if (!declaration) throw new Error(`Missing TypeScript alias for ${name}`);
    checkEnum(`${platform} ${name}`, enums.get(names[name] ?? name), literalValues(declaration.type));
  }
  checkEnum(`${platform} ProbeTarget`, enums.get('ProbeTarget'), targets.elements.map(node => node.text));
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
      if (['AppSplitMode', 'DnsScope', 'MediaRoute'].includes(expected)) {
        checkEnum(label, enums.get(expected), literalValues(member.type));
      } else if (actual !== expected && !(expected === 'string' && union)) {
        errors.push(`${label} expects ${expected}, got ${actual}`);
      }
      checked++;
    }
    for (const key of fields.keys()) errors.push(`${platform} ${name}.${key} missing from TypeScript`);
  }
}
if (errors.length) throw new Error(errors.join('\n'));
console.log(`IPC declarations match (${checked} field checks, ${enumChecks} enum checks across Windows and Linux)`);
