-- Orbit: reverse the segments, retaining the standard fake and UDP handlers.
-- If there is no domain marker, the first byte is still separated.
local reverse = assert(multidisorder)

function multisplit(ctx, d)
    if d.dis.tcp then
        d.arg.pos = "2,midsld"
        d.arg.seqovl = nil
        d.arg.seqovl_pattern = nil
    end
    return reverse(ctx, d)
end
