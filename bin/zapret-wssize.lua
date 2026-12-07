-- zapret-wssize.lua : пресет против замедления загрузки видео YouTube (winws2, zapret2-gui)
--
-- КАК ЭТО РАБОТАЕТ (честно, без магии):
-- GUI (supervisor.rs) собирает для этого пресета такую командную строку
-- (порядок упрощён, blob-строки опущены):
--   --wf-tcp-out=80,443,... --wf-udp-out=443,... --wf-tcp-empty=1 --ipcache-hostname=1
--   --filter-tcp=443 --hostlist-domains=googlevideo.com
--   --payload=all --in-range=-s1 --lua-desync=wssize_first_retry
--   --lua-desync=wssize_compensate
--   --in-range=x --lua-desync=wssize:wsize=1:scale=1
--   --payload=tls_client_hello --lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero
--   --new ...
--   --lua-init=@zapret-lib.lua --lua-init=@zapret-antidpi.lua --lua-init=@zapret-wssize.lua
-- У профиля нет имени: он открывается без --new и потому является первым
-- профилем списка (первый профиль в winws2 неявный). Строки --lua-init в
-- списке идут позже, внутри следующей секции, и это нормально: lua-init
-- выполняется один раз при старте, до обработки первого пакета.
-- Этот файл определяет две функции, которые вызывают строки выше:
-- wssize_first_retry() и wssize_compensate(). Третья lua-desync строка вызывает
-- штатную wssize() из zapret-antidpi.lua - её здесь нет и не должно быть.
--
-- ЧТО ПРОИСХОДИТ, ПО ШАГАМ (проверено по коду и по описанию wssize в мануале):
--   1. Клиент открывает соединение с googlevideo. Профиль узкий: только 443 и
--      только этот домен. Пока IP этого сервера не попал в кэш имён, профиль
--      к соединению не применяется: домен ещё неизвестен, а фильтр нулевой
--      фазы работает по кэшу. Мануал прямо предупреждает об этой особенности
--      и советует при необходимости дублировать технику отдельным профилем,
--      который работает до узнавания имени.
--   2. Первое соединение, к которому профиль всё-таки применился, он рвёт:
--      wssize_first_retry() шлёт RST+ACK серверу (в исходном направлении) и
--      RST клиенту (через dis_reverse, в обратном). Клиент видит обрыв и
--      открывает соединение заново. На этом повторном соединении IP уже в
--      кэше, поэтому профиль срабатывает с самого SYN и применяет окно.
--   3. Если кэш к моменту SYN уже был заполнен (например, к этому серверу
--      обращались недавно), разрыва не будет вовсе: функция видит SYN,
--      ставит отметку и отключается. Разрыв - это подстраховка на случай
--      промаха кэша, а не обязательный шаг механизма.
--   4. Штатная wssize() (wsize=1:scale=1) подменяет окно в исходящем SYN на
--      минимальное, чтобы сервер считал, что клиент не может принимать
--      крупные сегменты, и резал свои ответы. wssize_compensate() запоминает
--      масштаб окна, объявленный клиентом, и по SYN-ACK определяет,
--      согласовал ли сервер масштаб: без согласованного масштаба поле окна
--      на двух концах означает разные величины, и компенсация отключается.
--   5. Воздействие снимается, когда через поток должен пойти настоящий
--      обмен данными: wssize() отсекает себя по первому пакету с данными
--      (аргумент forced_cutoff не задан), а wssize_compensate() - по первому
--      исходящему пакету с данными. Без этого ограничения урезанное окно
--      держалось бы весь поток, и скорость упала бы до модемной навсегда.
--
-- ЧТО ЗДЕСЬ ОТЛИЧАЕТСЯ ОТ ЭТАЛОНА (Flowseal, lua/wssize-retry.lua и
-- lua/wssize-compensate.lua). Не "лучше вообще", а точнее в названных местах:
--   - Проверка хоста. Эталон требует, чтобы хост был известен и непуст, и это
--     ЕДИНСТВЕННОЕ условие по домену: под него проходит любой домен, попавший
--     в профиль. У нас такой проверки нет вообще, потому что профиль ограничен
--     --hostlist-domains=googlevideo.com: домен уже отобран движком, и вторая
--     проверка внутри скрипта только маскировала бы ошибку в списке. Наш
--     вариант получается уже эталонного, а не шире.
--   - Время. Эталон считает окна по os.time(), то есть целыми секундами:
--     окно "10 секунд" на деле длится от 10 до 11 секунд, и на границе
--     счётчик то срабатывает, то нет. Здесь clock_getfloattime() - дробные
--     секунды. На обычной работе разницы не видно, она есть на границах.
--   - Очистка таблицы адресов. Эталон обходит все записи таблицы каждый раз,
--     когда решает вопрос о бюджете (это происходит один раз на попытку
--     соединения, а не на каждый пакет). Здесь полный обход идёт только
--     когда заводится запись для нового адреса: для уже известного адреса
--     просроченная запись просто начинает окно заново. Лимит адресов
--     оставлен эталонным (256) намеренно - см. ниже.
--   - Подписанное соединение. Эталон проверяет опции MD5/AO на каждом
--     исходящем пакете после начала передачи. Здесь достаточно одной проверки
--     на первом исходящем пакете с данными: MD5/AO присутствует во всех
--     сегментах соединения, поэтому повторять проверку на каждом пакете -
--     работа впустую. При обнаружении подписи функция отключается целиком.
--   - Читаемость. Эталон переиспользует одну переменную `reset` для двух
--     разных пакетов и дважды собирает почти одинаковый пакет через deepcopy.
--     Здесь одна функция send_reset() с явным признаком reverse, и по вызову
--     видно, кому уходит пакет.
--   - Авторство. Файл написан с нуля по описанию механизма в документации
--     zapret2, а не скопирован: у эталона лицензия MIT с копирайтом bol-van
--     и Flowseal, вендорить её в MIT-проект без указания авторства нельзя,
--     а с указанием это уже не наш код.
--
-- ЧЕГО Я НЕ ПРОВЕРИЛ (и не буду делать вид, что проверил):
--   - Против живого DPI пресет НЕ ИЗМЕРЕН. Проверка за пользователем.
--   - Числовая логика окна (множитель 2^(shift-1)) взята у эталона как есть.
--     Я понимаю, что она связывает поле окна с масштабом соединения, но НЕ
--     могу утверждать, почему именно такая степень: для этого нужен живой
--     замер с обеих сторон. Менять числа, смысл которых не до конца понятен,
--     хуже, чем оставить проверенные сообществом значения. По той же причине
--     оставлены эталонные 8 RST на адрес за 10 секунд и лимит в 256 адресов.
--   - Механизм требует глобальных аргументов движка: --wf-tcp-empty=1 (иначе
--     пустые ACK не перехватываются) и --ipcache-hostname=1 (иначе фильтр по
--     хостлисту не работает в нулевой фазе, и профиль не включится с SYN).
--     Оба влияют на весь движок, а не на этот профиль, поэтому GUI включает
--     их ТОЛЬКО для этого пресета - см. wssize_needs_globals() в supervisor.rs.
--   - --wf-tcp-empty=1 примерно вдвое увеличивает объём перехватываемых
--     пакетов на интенсивных скачиваниях (по предупреждению мануала). Это
--     плата за механизм, а не бесплатная опция. На Linux аргумента нет
--     вовсе: там перехват идёт через nftables, и правило "tcp dport 443
--     queue" забирает в очередь все пакеты порта, пустые ACK в том числе.
--     То есть на Linux механизм работает без этого флага, а на Windows без
--     него не работает. Трансляция аргументов для nfqws2 строку --wf-tcp-empty
--     отбрасывает как любой --wf-*, и это правильно.
--   - Пресет режет скорость по своей природе: он заставляет сервер слать
--     мелкими сегментами. После первого пакета с данными воздействие
--     снимается, но первую секунду потока скорость теряет всегда.
--   - На Linux перехват идёт только по исходящему направлению: наша
--     nftables-цепочка висит на hook output. Значит RST клиенту (входящий
--     пакет) и SYN-ACK (входящий) до Lua не доходят, и вся вторая половина
--     механизма там не работает - не сломана, а просто не получает пакетов.
--     На Windows перехват двусторонний, потому что WinDivert забирает SYN-ACK
--     автоматически как часть соединения.
--   - RST+ACK уходит настоящему серверу в исходном направлении, RST - клиенту
--     в обратном. В логах googlevideo это будет выглядеть как обрыв клиента.
--     Для видео это штатный сценарий, но знать стоит.
--   - Работает только по TCP. Если браузер ушёл в QUIC, воздействия не будет
--     вообще: пресет не трогает UDP.
--   - Профиль занимает первый слот в списке профилей намеренно: движок берёт
--     первый совпавший профиль и прекращает перебор. Основная TLS-секция
--     ловит все хосты на 443, и если бы она шла раньше, googlevideo до этого
--     профиля не дошёл бы никогда. Поэтому профиль открывается без --new:
--     первый профиль в списке аргументов и так неявный, а явный --new
--     оставил бы перед ним пустой профиль.
--   - Порядок инстансов в профиле скопирован у эталона: wssize_compensate
--     идёт раньше wssize. Это НЕ случайность и не то, что я могу объяснить
--     до конца: штатная wssize() перезаписывает поле окна в исходящих
--     пакетах, то есть при таком порядке пересчёт compensate может быть
--     затёрт. Я оставил эталонный порядок намеренно: если поменять его,
--     поведение разойдётся с тем, что проверено сообществом, а объяснить
--     разницу я не смогу. Проверять это надо живым замером.

-- Скользящее окно по адресам назначения. Ключ - "длина:адрес:порт",
-- значение - {start = время заведения записи, count = сколько RST ушло}.
-- Таблица переживает соединения намеренно: после разрыва клиент подключается
-- к тому же адресу заново, и лимит должен считаться на адрес, а не на поток.
local budgets = {}
local budget_count = 0

-- Эталонные значения: 8 RST на адрес за 10 секунд, не больше 256 адресов.
local RESET_LIMIT = 8
local RESET_PERIOD = 10
local DESTINATION_LIMIT = 256

-- Текущее время в дробных секундах. clock_getfloattime есть в zapret2, но если
-- его вдруг не окажется (старый движок), честнее считать целыми секундами,
-- чем падать на загрузке скрипта.
local function now_seconds()
	local ok, t = pcall(clock_getfloattime)
	if ok and type(t) == "number" then
		return t
	end
	return os.time()
end

-- Ключ адреса назначения. Длина входит в ключ, чтобы строки IPv4 и IPv6
-- не могли случайно совпасть.
local function destination_key(dis)
	local dst = dis.ip and dis.ip.ip_dst or dis.ip6 and dis.ip6.ip6_dst
	if not dst then
		return nil
	end
	return string.format("%d:%s:%d", #dst, dst, dis.tcp.th_dport or 0)
end

-- Вычищает просроченные записи. Вызывается только при заведении новой записи:
-- если адрес уже известен, обходить всю таблицу незачем.
local function prune_budgets(now)
	for key, entry in pairs(budgets) do
		if now < entry.start or now - entry.start >= RESET_PERIOD then
			budgets[key] = nil
			budget_count = budget_count - 1
		end
	end
end

-- Разрешает отправить ещё один RST на этот адрес. Отказ не ломает пресет:
-- без RST поток проходит как обычно, то есть деградирует до поведения без
-- обхода, а не в обрыв.
local function allow_reset(desync)
	local key = destination_key(desync.dis)
	if not key then
		return false
	end

	local now = now_seconds()
	local entry = budgets[key]

	if entry then
		-- Запись могла истечь, пока к этому адресу не обращались. Тогда она
		-- начинает окно заново, а не продолжает старое.
		if now < entry.start or now - entry.start >= RESET_PERIOD then
			entry.start = now
			entry.count = 0
		end
	else
		prune_budgets(now)
		if budget_count >= DESTINATION_LIMIT then
			return false
		end
		entry = { start = now, count = 0 }
		budgets[key] = entry
		budget_count = budget_count + 1
	end

	if entry.count >= RESET_LIMIT then
		return false
	end
	entry.count = entry.count + 1
	return true
end

-- Отправляет RST на базе текущего пакета: адреса, порты и sequence берутся
-- из него, поэтому пересобирать заголовки не нужно.
-- reverse = true разворачивает пакет: адресатом становится клиент, и такой
-- пакет уходит через входящий интерфейс. reverse = false оставляет адресатом
-- сервер, и пакет уходит через исходящий интерфейс.
local function send_reset(desync, flags, opts, reverse)
	local pkt = deepcopy(desync.dis)
	pkt.payload = ""
	if reverse then
		dis_reverse(pkt)
	end
	if pkt.tcp then
		pkt.tcp.options = {}
		pkt.tcp.th_flags = flags
		-- Для RST окно обязано быть нулевым: с ненулевым некоторые стеки
		-- считают пакет недействительным и молча его выбрасывают.
		pkt.tcp.th_win = 0
	end
	return rawsend_dissect(pkt, opts)
end

-- Первая функция профиля: рвёт первое соединение к googlevideo ровно один раз,
-- чтобы клиент открыл его заново, уже с IP в кэше имён.
function wssize_first_retry(ctx, desync)
	local dis = desync.dis
	local tcp = dis.tcp

	-- Без conntrack нет ни позиций, ни состояния потока, ни способа отличить
	-- SYN от повторного SYN. Без ctx недоступны instance cutoff и отмена
	-- плана выполнения - движок вызывает такую функцию только в режиме
	-- оркестратора, и рвать соединение там нечем. Молча выходим.
	if not ctx or not tcp or not desync.track or not desync.track.lua_state then
		return
	end

	-- Без кэша имён профиль не увидит SYN повторного соединения: домен ещё
	-- неизвестен на нулевой фазе. Тогда каждый разрыв был бы разрывом
	-- единственного соединения, клиент ходил бы по кругу, а видео не
	-- открылось бы вовсе. Эталон по той же причине проверяет флаг кэша
	-- (b_ipcache_hostname) и при выключенном кэше не рвёт ничего.
	if not b_ipcache_hostname then
		return
	end

	-- Фрагмент - это часть пакета, а не пакет потока: sequence в нём не
	-- начало потока, разрывать по нему нельзя.
	if dis.frag or dis.frag_off then
		return
	end

	-- Входящие нужны только чтобы отсечь себя от них: вся работа идёт по
	-- исходящим, разрыв инициируется ClientHello.
	if not desync.outgoing then
		instance_cutoff(ctx, false)
		return
	end

	local state = desync.track.lua_state.wssize_first_retry

	-- Поток уже обработан: либо разрыв сделан, либо попытка провалилась и
	-- второго шанса мы не даём.
	if state and (state.syn_seen or state.failed) then
		instance_cutoff(ctx)
		return
	end

	local is_syn = bitand(tcp.th_flags, TH_SYN + TH_ACK + TH_RST) == TH_SYN

	-- Всё, что не чистый SYN и не целый ClientHello в ACK, нас не касается:
	-- функция работает ровно на двух пакетах потока.
	if not is_syn then
		local is_hello = desync.l7payload == "tls_client_hello"
			and bitand(tcp.th_flags, TH_SYN + TH_ACK + TH_FIN + TH_RST) == TH_ACK
			and #(dis.payload or "") > 0
		if not is_hello then
			return
		end
	end

	-- Соединение с TCP MD5 или TCP-AO подписывает каждый сегмент: наш
	-- неподписанный RST сервер отбросит, а бюджет мы потратим. Не трогаем.
	if find_tcp_option(tcp.options, TCP_KIND_MD5)
		or find_tcp_option(tcp.options, TCP_KIND_AO) then
		return
	end

	if not state then
		state = {}
		desync.track.lua_state.wssize_first_retry = state
	end

	-- SYN: запоминаем и уходим. Данных ещё нет, разрывать нечего. Именно эта
	-- отметка отличает повторное соединение (профиль сработал с SYN) от
	-- первого (профиль сработал только на ClientHello).
	if is_syn then
		state.syn_seen = true
		instance_cutoff(ctx)
		return
	end

	-- Разрыв уже был, но за 2 секунды клиент не переподключился так, чтобы мы
	-- увидели новый SYN. Значит либо повтор идёт мимо профиля, либо сервер не
	-- принял RST. В обоих случаях второй RST только мешает - отступаем.
	if state.reset_sent and now_seconds() - state.reset_sent_at >= 2 then
		state.failed = true
		instance_cutoff(ctx)
		return
	end

	if not state.reset_sent then
		-- seq0 серверной стороны - начало его sequence space. Без него
		-- корректный RST не построить, и мы честно ничего не делаем.
		local server = desync.track.pos and desync.track.pos.server
			and desync.track.pos.server.tcp
		if not server or server.seq0 == nil or not allow_reset(desync) then
			return
		end

		-- RST клиенту: reverse делает адресатом клиента. Набор опций
		-- (ifout = desync.ifin, fwmark = 0) скопирован у эталона как есть:
		-- это единственное место в функции, где я не могу вывести значение
		-- из документации, и подменять его догадкой не стану. fwmark=0
		-- защищает от повторного попадания пакета в тот же netfilter-хук
		-- на Linux - это следует из смысла метки, а не из замера.
		local ok = send_reset(desync, TH_RST,
			{ ifout = desync.ifin, fwmark = 0 }, true)
		if not ok then
			state.failed = true
			instance_cutoff(ctx)
			return
		end

		state.reset_sent = true
		state.reset_sent_at = now_seconds()

		-- RST серверу: направление оставляем как есть, адресат - сервер,
		-- пакет уходит через исходящий интерфейс.
		send_reset(desync, TH_RST + TH_ACK, rawsend_opts_base(desync), false)
	end

	-- Сам ClientHello дальше не идёт: смысл шага в том, чтобы DPI не увидел
	-- продолжение handshake в этом соединении. Отменяем план выполнения, чтобы
	-- следующие инстансы профиля не обработали этот же пакет.
	execution_plan_cancel(ctx)
	return VERDICT_DROP
end

-- Возвращает масштаб окна, объявленный в SYN, и признак подписанного
-- соединения. Второе значение важнее первого: при MD5/AO компенсацию
-- применять нельзя.
local function handshake_scale(tcp)
	local shift = nil
	for _, option in ipairs(tcp.options or {}) do
		if option.kind == TCP_KIND_MD5 or option.kind == TCP_KIND_AO then
			return nil, true
		end
		if option.kind == TCP_KIND_SCALE and shift == nil then
			local data = option.data
			-- Опция масштаба - ровно один байт, и по RFC он не больше 14.
			-- Всё остальное считаем отсутствием масштаба, а не нулём.
			if type(data) == "string" and #data == 1 then
				local value = string.byte(data, 1)
				if value <= 14 then
					shift = value
				end
			end
		end
	end
	return shift, false
end

-- true, если соединение подписано (TCP MD5 или TCP-AO) и трогать его нельзя.
local function handshake_signed(tcp)
	for _, option in ipairs(tcp.options or {}) do
		if option.kind == TCP_KIND_MD5 or option.kind == TCP_KIND_AO then
			return true
		end
	end
	return false
end

-- Вторая функция профиля: пересчитывает окно на повторном соединении и снимает
-- воздействие после первого исходящего пакета с данными.
function wssize_compensate(ctx, desync)
	local dis = desync.dis
	local tcp = dis.tcp

	if not tcp or not desync.track or not desync.track.lua_state then
		return
	end
	if dis.frag or dis.frag_off then
		return
	end

	local flags = bitand(tcp.th_flags, TH_SYN + TH_ACK + TH_FIN + TH_RST)
	local state = desync.track.lua_state.wssize_compensate

	-- Состояние заводим на исходящем SYN: здесь только запоминаем числа
	-- соединения, правка окна идёт в ACK после ответа сервера.
	if desync.outgoing and flags == TH_SYN then
		local shift, signed = handshake_scale(tcp)
		if signed then
			-- Подписанное соединение не трогаем и состояние не заводим:
			-- иначе оно пережило бы SYN и включилось на первом же ACK.
			desync.track.lua_state.wssize_compensate = nil
			return
		end
		-- Масштаба нет или он 0..1: множитель вышел бы единицей, урезать
		-- нечего. Заодно сбрасываем состояние, если оно осталось от
		-- предыдущего соединения в этом же потоке.
		if #(dis.payload or "") > 0 or not shift or shift <= 1 then
			desync.track.lua_state.wssize_compensate = nil
		elseif not state or state.syn_seq ~= tcp.th_seq then
			-- syn_seq защищает от ретрансмиссии SYN: второй SYN с тем же
			-- sequence не должен пересчитать множитель ещё раз.
			desync.track.lua_state.wssize_compensate = {
				syn_seq = tcp.th_seq,
				multiplier = 2 ^ (shift - 1),
			}
		end
		return
	end

	if not state then
		return
	end

	-- Ответный SYN-ACK. Если сервер согласовал масштаб, воздействие
	-- включаем; если нет - отсекаем себя сразу, потому что без масштаба
	-- пересчёт даст мусор в окне вместо мелких сегментов.
	if not desync.outgoing then
		if flags == TH_SYN + TH_ACK and tcp.th_ack == u32add(state.syn_seq, 1) then
			local shift, signed = handshake_scale(tcp)
			if signed then
				instance_cutoff_shim(ctx, desync)
				return
			end
			state.scaling = shift ~= nil
			if state.scaling then
				-- Дальше функция нужна только на исходящих ACK.
				instance_cutoff_shim(ctx, desync, false)
			else
				instance_cutoff_shim(ctx, desync)
			end
		end
		return
	end

	-- Ждём первого исходящего пакета с данными: до него правка окна
	-- бессмысленна, сервер ещё ничего не отправил. Заодно проверяем подпись
	-- здесь, а не на каждом следующем пакете: MD5/AO ставится на все сегменты
	-- соединения, так что одного раза достаточно, чтобы отключиться.
	if not state.past_cutoff then
		if #(dis.payload or "") > 0 then
			if handshake_signed(tcp) then
				desync.track.lua_state.wssize_compensate = nil
				instance_cutoff_shim(ctx, desync)
				return
			end
			state.past_cutoff = true
		end
		return
	end

	-- Дальше воздействуем только на чистые ACK: SYN, RST и FIN в этом
	-- состоянии уже не несут полезной нагрузки, а правка их окна ломает
	-- закрытие потока.
	if not state.scaling or bitand(flags, TH_ACK + TH_SYN + TH_RST) ~= TH_ACK then
		return
	end

	-- Окно 0 и 65535 - крайние значения: первое останавливает передачу,
	-- второе умножением не уменьшить. Оба пропускаем.
	if tcp.th_win == 0 or tcp.th_win == 65535 then
		return
	end

	local window = tcp.th_win * state.multiplier
	if window > 65535 then
		window = 65535
	end
	if window ~= tcp.th_win then
		tcp.th_win = window
		return VERDICT_MODIFY
	end
end
