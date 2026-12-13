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
  // Run the shipped splitter with deterministic marker resolution and an
  // in-memory sender. No network or native engine privileges required.
  for (const preset of ['prism', 'orbit']) {
    lua.global.set('stock', readFileSync('strategies/zapret-antidpi.lua', 'utf8'));
    lua.global.set('preset', preset);
    lua.global.set('profile', readFileSync(`strategies/zapret-${preset}.lua`, 'utf8'));
    await lua.doString(`
      local env = setmetatable({}, {__index = _G})
      assert(load(stock, 'antidpi', 't', env))()
      env.VERDICT_PASS, env.VERDICT_DROP = 0, 1
      env.direction_cutoff_opposite = function() end
      env.direction_check = function() return true end
      env.payload_check, env.replay_first = env.direction_check, env.direction_check
      env.blob_or_def = function() end
      env.delete_pos_1 = function(pos) assert(pos[1] > 1) end
      env.replay_drop_set = function(d) d.dropped = true end
      env.fake = function() return 'stock' end
      assert(load(profile, preset, 't', env))()
      assert(env.fake({}, {dis={udp=true}}) == 'stock')
      assert((env.fake({}, {dis={tcp=true}}) == 'stock') == (preset == 'orbit'))
      for _, domain in ipairs({true, false}) do
        local data, offsets = 'abcdefgh', {}
        env.resolve_multi_pos = function(_, _, markers)
          assert(markers == '2,midsld')
          return domain and {2,5} or {2}
        end
        env.rawsend_payload_segmented = function(_, part, offset)
          assert(data:sub(offset+1,offset+#part) == part)
          offsets[#offsets+1] = offset
          return true
        end
        local d = {dis={tcp=true,payload=data},arg={seqovl='5'}}
        assert(env.multisplit({},d) == 1 and d.dropped)
        local expected = preset == 'orbit' and (domain and '410' or '10') or (domain and '014' or '01')
        assert(table.concat(offsets) == expected)
        env.rawsend_payload_segmented = function() return false end
        d.dropped = false
        assert(env.multisplit({},d) == 0 and not d.dropped)
      end
    `);
  }
  console.log('Prism and Orbit offline checks passed');
} finally {
  lua.global.close();
}
