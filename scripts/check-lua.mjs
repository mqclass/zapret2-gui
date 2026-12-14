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
  // The engine exposes the first fragment with frag_off = 0. It must be
  // forwarded unchanged, just like subsequent fragments and legacy inputs.
  for (const dir of ['strategies', 'bin']) {
    lua.global.set('library', readFileSync(`${dir}/zapret-lib.lua`, 'utf8'));
    await lua.doString(`
      local env = setmetatable({
        NFQWS2_COMPAT_VER = 6,
        bitnot = function(x) return ~x end,
        bitxor = function(a,b,c) return a ~ b ~ c end,
        getpid = function() return 1 end,
        gettid = function() return 2 end,
        clock_gettime = function() return 3 end,
        DLOG = function() end,
      }, {__index = _G})
      env._G = env
      assert(load(library, 'zapret-lib', 't', env))()
      local options = {ipfrag={ipfrag='split', ipfrag_disorder=true}}
      local sent
      env.rawsend_dissect = function(packet)
        sent[#sent+1] = packet
        return true
      end
      env.split = function(packet) return { 'first', 'last' } end
      for _, packet in ipairs({{frag_off=0}, {frag_off=4}, {frag=true}}) do
        sent = {}
        assert(env.rawsend_dissect_ipfrag(packet, options))
        assert(#sent == 1 and sent[1] == packet, 'existing fragment was split again')
      end
      sent = {}
      assert(env.rawsend_dissect_ipfrag({}, options))
      assert(#sent == 2 and sent[1] == 'last' and sent[2] == 'first')
    `);
  }
  console.log('IP fragment forwarding and ordering checks passed');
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
