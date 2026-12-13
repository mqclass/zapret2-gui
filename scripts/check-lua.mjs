import { readFileSync, readdirSync } from 'node:fs';
import { LuaFactory } from 'wasmoon';

const lua = await new LuaFactory().createEngine();
let count = 0;
try {
  for (const dir of ['strategies', 'bin']) {
    const files = readdirSync(dir).filter(name => name.endsWith('.lua'));
    if (!files.length) throw new Error(`No Lua files under ${dir}`);
    for (const name of files) {
      const file = `${dir}/${name}`;
      lua.global.set('source', readFileSync(file, 'utf8'));
      lua.global.set('filename', `@${file}`);
      const error = await lua.doString('local f, err = load(source, filename, "t"); return err');
      if (error) {
        console.error(error);
        process.exitCode = 1;
      }
      count++;
    }
  }
  console.log(`${count} Lua files checked`);
} finally {
  lua.global.close();
}
