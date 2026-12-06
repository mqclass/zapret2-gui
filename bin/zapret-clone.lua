-- zapret-clone.lua : пресет с клонированием настоящего ClientHello для winws2 (zapret2-gui)
--
-- КАК ЭТО РАБОТАЕТ (честно, без магии):
-- GUI (supervisor.rs, ветка discovered-стратегий) запускает winws2 так:
--   --lua-init=@zapret-lib.lua --lua-init=@zapret-antidpi.lua --lua-init=@zapret-clone.lua
--   --filter-tcp=80,443,2053,2083,2087,2096,8443
--   --payload=tls_client_hello --lua-desync=fake:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero
--   --payload=http_req        --lua-desync=fake:blob=fake_default_http:tcp_md5:tcp_ts=-600000:ip_id=zero
--   --payload=tls_client_hello,http_req --lua-desync=multisplit:pos=2:seqovl=5:seqovl_pattern=0x1603030000
--   --blob=discord_udp:@ACTIVE_DISCORD_UDP.bin --blob=quic_google:@quic_initial_www_google_com.bin
--   --new=discord_voice --filter-udp=19294-19344,50000-65535 --filter-l7=discord,stun --payload=all --out-range=n1-n4 --lua-desync=fake:blob=discord_udp:repeats=6
--   --new=quic --filter-udp=443 --hostlist=list-general.txt --hostlist=list-general-user.txt --hostlist=list-google.txt --payload=quic_initial --lua-desync=fake:blob=quic_google:repeats=11 --lua-desync=udplen:increment=32:min=1200:max=1300
-- Этот файл ОБЯЗАТЕЛЬНО определяет функции fake() и multisplit(), которые
-- вызывают фиксированные аргументы выше. multisplit() взят из эталона
-- strategies/zapret-antidpi.lua без изменений; fake() переписан (см. ниже).
--
-- ЧТО МЕНЯЕТ ЭТОТ ПРЕСЕТ ОТНОСИТЕЛЬНО ЭТАЛОНА:
--   fake: вместо статичного дампа fake_default_tls уходит копия НАСТОЯЩЕГО
--     ClientHello этого же соединения. Копия - это исходные байты с двумя
--     правками равной длины: свежий random (32 байта) и случайный SNI той же
--     длины. Список шифров, расширения, их порядок, ALPN, поддерживаемые
--     группы, key_share и паддинг остаются байт в байт такими, какими их
--     прислал браузер, поэтому отпечаток JA3/JA4 копии совпадает с настоящим
--     отпечатком процесса, а не с отпечатком чужого дампа.
--     К клону не применяется tls_mod: он правит уже готовый дамп (rnd,
--     rndsni, dupsid) и разрушил бы достоверность копии. Остальные опции
--     обмана остаются: tcp_md5 - отдельный механизм обхода, к содержимому
--     фейка он отношения не имеет; tcp_ts=-600000 и ip_id=zero - это поля
--     заголовков, они не меняют байты ClientHello и отпечаток не портят.
--     Если клонировать не удалось, пресет уходит на статичный блоб ровно
--     с тем же набором опций, что у эталона, - то есть деградирует до
--     него без потерь.
--   http_req и UDP: остаются на статичных блобах (fake_default_http,
--     discord_udp, quic_google) с полным эталонным фейком - клонировать
--     там нечего.
--
-- ЗАЧЕМ ЭТО НУЖНО:
--   Статичный дамп - это один и тот же ClientHello на всех машинах и во
--   всех соединениях. DPI, который запоминает отпечатки фейков, выучивает
--   такой дамп за один сеанс и перестаёт на него реагировать, а заодно
--   видит связку "один и тот же отпечаток на разные домены". Копия
--   настоящего ClientHello такого признака не даёт: она отличается от
--   соединения к соединению ровно так же, как отличаются настоящие
--   соединения этого браузера.
--
-- ЧЕСТНЫЕ ОГРАНИЧЕНИЯ:
--   - Против живого DPI НЕ ИЗМЕРЕН. Новый пресет, проверит пользователь
--     автоподбором на своей Windows-машине.
--   - Клон строится только когда ClientHello целиком лежит в одном пакете
--     или уже собран движком (desync.reasm_data). На раздробленном и ещё не
--     собранном ClientHello клонировать нечего, и пресет честно откатывается
--     на статичный блоб - то есть деградирует до эталона, а не ломается.
--   - Клон уходит на тот же адрес и порт, что и настоящий ClientHello:
--     сервер получит хендшейк с чужим SNI и закроет соединение. Так ведёт
--     себя любой fake, включая эталонный с rndsni; на работу настоящего
--     соединения это не влияет.
--   - Если в ClientHello нет SNI, имён не ровно одно или имя короче 4
--     символов, подменять нечего и пресет уходит на статичный блоб: копия
--     без подмены SNI была бы просто лишним дублем настоящего трафика.
--   - Стоимость на соединение: два разбора ClientHello (до и после правки,
--     второй - самопроверка) на первом пакете потока. Пересборки нет:
--     правим байты на месте. Дальше пресет ничего не делает.

-- Случайное имя той же длины и той же формы, что исходное: первая метка
-- заменяется на случайную, хвост после первой точки сохраняется как есть.
-- Собирается из brandom() - он гарантированно есть (им пользуется
-- zapret-lib для tcp_md5 и для random в tls_reconstruct), в отличие от
-- brandom_az/genhost, которые в поставляемых пресетах почти не вызываются.
local function random_label(n)
	local s = brandom(n)
	local out = {}
	for i = 1, n do
		local b = string.byte(s, i) % 26
		out[i] = string.char(97 + b)
	end
	return table.concat(out)
end

local function random_host_like(name)
	local dot = string.find(name, ".", 1, true)
	if not dot then
		if #name < 2 then
			return nil
		end
		return random_label(#name)
	end
	if dot == 1 then
		-- имя с ведущей точкой не бывает настоящим хостом: не трогаем
		return nil
	end
	if dot == 2 then
		-- метка из одного символа: random_label(0) звать нельзя
		return random_label(1) .. string.sub(name, dot)
	end
	return random_label(dot - 1) .. string.sub(name, dot)
end

-- Найти ровно одно вхождение needle в haystack. Возвращает позицию или nil,
-- если вхождений нет или их несколько: при неоднозначности правка не
-- безопасна, лучше откатиться на статичный блоб.
local function find_unique(haystack, needle)
	local p1, p2 = string.find(haystack, needle, 1, true)
	if not p1 then
		return nil
	end
	if string.find(haystack, needle, p2 + 1, true) then
		return nil
	end
	return p1, p2
end

-- Клон настоящего ClientHello: копия исходных байтов, в которой заменены
-- ровно два поля равной длины - random и SNI. Всё остальное (шифры,
-- расширения, их порядок, ALPN, группы, key_share, паддинг) остаётся
-- байт в байт исходным, поэтому отпечаток JA3/JA4 совпадает с настоящим.
-- Сборка через tls_reconstruct для этого не годится: она пересобирает
-- сообщение из разобранной структуры, и любое расширение, которое
-- разборщик не умеет собирать обратно, тихо теряется.
--
-- Клон без подмены SNI бессмысленен: это была бы побайтовая копия
-- настоящего ClientHello с другим random, то есть просто лишний дубль
-- трафика. Поэтому обе правки обязательны; если хоть одна не удалась,
-- возвращаем nil и вызывающий уходит на статичный блоб.
local function clone_client_hello(desync)
	local src = desync.reasm_data or desync.dis.payload
	if not src or #src == 0 then
		return nil
	end
	local tdis = tls_dissect(src)
	if not tdis or not tdis.handshake then
		return nil
	end
	local ch = tdis.handshake[TLS_HANDSHAKE_TYPE_CLIENT]
	if not ch or not ch.dis then
		return nil
	end
	local dis = ch.dis
	local out = src

	-- random: 32 байта исходного значения уникальны в пакете, поэтому
	-- ищем их как есть и заменяем на свежие той же длины.
	local rnd = dis.random
	if not rnd or #rnd ~= 32 then
		return nil
	end
	local p1, p2 = find_unique(out, rnd)
	if not p1 then
		return nil
	end
	out = string.sub(out, 1, p1 - 1) .. brandom(32) .. string.sub(out, p2 + 1)

	-- SNI: имя ищем вместе с трёхбайтовым заголовком (тип 0 + длина),
	-- чтобы не попасть в совпадение внутри другого расширения. Меняем
	-- только когда имя ровно одно: два имени, склеенные в одно, сдвинули
	-- бы длину ClientHello.
	local idx = dis.ext and array_field_search(dis.ext, "type", TLS_EXT_SERVER_NAME)
	local list = idx and dis.ext[idx].dis and dis.ext[idx].dis.list
	local name = list and #list == 1 and list[1].name
	if not name or #name < 4 or #name > 0xFFFF then
		return nil
	end
	-- Заголовок записи server_name собираем сами: bu16() в пресетах не
	-- используется, а лишняя зависимость здесь ни к чему.
	local hdr = "\0" .. string.char(math.floor(#name / 256), #name % 256)
	p1, p2 = find_unique(out, hdr .. name)
	if not p1 then
		return nil
	end
	local newname = random_host_like(name)
	if not newname or #newname ~= #name then
		return nil
	end
	out = string.sub(out, 1, p2 - #name) .. newname .. string.sub(out, p2 + 1)

	-- Проверка целостности: после правки пакет обязан по-прежнему
	-- разбираться как ClientHello той же длины. Если нет - откат на блоб.
	if #out ~= #src then
		return nil
	end
	local check = tls_dissect(out)
	if not check or not check.handshake
		or not check.handshake[TLS_HANDSHAKE_TYPE_CLIENT]
		or not check.handshake[TLS_HANDSHAKE_TYPE_CLIENT].dis
	then
		return nil
	end

	return out
end

-- nfqws1 : "--dpi-desync=fake"
-- Вариация эталона: payload фейка - клон настоящего ClientHello.
function fake(ctx, desync)
	direction_cutoff_opposite(ctx, desync)
	-- by default process only outgoing known payloads. works only for tcp and udp
	if (desync.dis.tcp or desync.dis.udp) and direction_check(desync) and payload_check(desync) then
		if replay_first(desync) then
			if not desync.arg.blob then
				error("fake: 'blob' arg required")
			end
			if desync.arg.optional and not blob_exist(desync, desync.arg.blob) then
				DLOG("fake: blob '"..desync.arg.blob.."' not found. skipped")
				return
			end
			-- clone: клон уходит как есть. tls_mod здесь не применяется
			-- намеренно: он правит готовый дамп (rnd, rndsni, dupsid) и
			-- разрушил бы достоверность копии. tcp_md5 остаётся - это
			-- отдельный механизм обхода, содержимого фейка он не касается.
			-- desync.arg при этом не мутируется: аргументы принадлежат
			-- экземпляру и пережили бы текущий пакет.
			local clone
			if desync.l7payload == "tls_client_hello" then
				clone = clone_client_hello(desync)
			end
			if clone then
				if b_debug then DLOG("fake: cloned client hello "..#clone.." bytes") end
				if b_debug then DLOG("fake: "..hexdump_dlog(clone)) end
				rawsend_payload_segmented(desync, clone)
			else
				-- Откат: ровно эталонное поведение со статичным блобом,
				-- включая tcp_md5 и tls_mod.
				local fake_payload = blob(desync, desync.arg.blob)
				if desync.l7payload == "tls_client_hello" then
					DLOG("fake: client hello not clonable yet, using static blob")
				end
				if desync.reasm_data and desync.arg.tls_mod then
					local pl = tls_mod_shim(desync, fake_payload, desync.arg.tls_mod, desync.reasm_data)
					if pl then fake_payload = pl end
				end
				-- check debug to save CPU
				if b_debug then DLOG("fake: "..hexdump_dlog(fake_payload)) end
				rawsend_payload_segmented(desync,fake_payload)
			end
		else
			DLOG("fake: not acting on further replay pieces")
		end
	end
end

-- nfqws1 : "--dpi-desync=multisplit"
-- Эталон без изменений: параметры GUI (pos=2, seqovl=5) действуют как есть.
function multisplit(ctx, desync)
	if not desync.dis.tcp then
		-- do not cutoff on related icmp
		if not desync.dis.icmp then instance_cutoff_shim(ctx, desync) end
		return
	end
	direction_cutoff_opposite(ctx, desync)
	if desync.arg.optional and desync.arg.blob and not blob_exist(desync, desync.arg.blob) then
		DLOG("multisplit: blob '"..desync.arg.blob.."' not found. skipped")
		return
	end
	local data = blob_or_def(desync, desync.arg.blob) or desync.reasm_data or desync.dis.payload
	if #data>0 and direction_check(desync) and payload_check(desync) then
		if replay_first(desync) then
			local spos = desync.arg.pos or "2"
			-- check debug to save CPU
			if b_debug then DLOG("multisplit: split pos: "..spos) end
			local pos = resolve_multi_pos(data, desync.l7payload, spos)
			if b_debug then DLOG("multisplit: resolved split pos: "..table.concat(zero_based_pos(pos)," ")) end
			delete_pos_1(pos) -- cannot split at the first byte
			if #pos>0 then
				for i=0,#pos do
					local pos_start = pos[i] or 1
					local pos_end = i<#pos and pos[i+1]-1 or #data
					local part = string.sub(data,pos_start,pos_end)
					local seqovl=0
					if i==0 and desync.arg.seqovl and tonumber(desync.arg.seqovl)>0 then
						seqovl = tonumber(desync.arg.seqovl)
						local pat="\x00"
						if desync.arg.seqovl_pattern then
							if desync.arg.optional and not blob_exist(desync, desync.arg.seqovl_pattern) then
								DLOG("multisplit: blob '"..desync.arg.seqovl_pattern.."' not found. using zero pattern")
							else
								pat = blob(desync,desync.arg.seqovl_pattern)
							end
						end
						part = pattern(pat,1,seqovl)..part
					end
					if b_debug then DLOG("multisplit: sending part "..(i+1).." "..(pos_start-1).."-"..(pos_end-1).." len="..#part.." seqovl="..seqovl.." : "..hexdump_dlog(part)) end
					if not rawsend_payload_segmented(desync,part,pos_start-1-seqovl) then
						return VERDICT_PASS
					end
				end
				replay_drop_set(desync)
				return desync.arg.nodrop and VERDICT_PASS or VERDICT_DROP
			else
				DLOG("multisplit: no valid split positions")
			end
		else
			DLOG("multisplit: not acting on further replay pieces")
		end
		-- drop replayed packets if reasm was sent successfully in splitted form
		if replay_drop(desync) then
			return desync.arg.nodrop and VERDICT_PASS or VERDICT_DROP
		end
	end
end
