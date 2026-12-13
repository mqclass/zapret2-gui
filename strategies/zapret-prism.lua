-- Prism: split in order, without overlap or additional TCP payloads.
-- Keep the stock UDP behavior for QUIC and voice.
local split = assert(multisplit)
local send_fake = assert(fake)

function fake(ctx, d)
    if not d.dis.tcp then return send_fake(ctx, d) end
    direction_cutoff_opposite(ctx, d)
end

function multisplit(ctx, d)
    if d.dis.tcp then
        d.arg.pos = "2,midsld"
        d.arg.seqovl = nil
        d.arg.seqovl_pattern = nil
    end
    return split(ctx, d)
end
