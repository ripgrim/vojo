-- Scope these adapters to the npm modules. Game code sees the Vortex globals.
local bits = {}
local full = 4294967296

-- React's scheduler represents priorities and effects as 32-bit masks.
local function band(a, b, ...)
    a, b = a % full, b % full
    local result, place = 0, 1
    while a > 0 and b > 0 do
        if a % 2 == 1 and b % 2 == 1 then result += place end
        a, b, place = math.floor(a / 2), math.floor(b / 2), place * 2
    end
    if select("#", ...) > 0 then return band(result, ...) end
    return result
end

local function bor(a, b, ...)
    local result = (a + b - band(a, b)) % full
    if select("#", ...) > 0 then return bor(result, ...) end
    return result
end

bits.band, bits.bor = band, bor
bits.bnot = function(n) return full - 1 - n % full end
bits.lshift = function(n, shift) return math.floor(n % full * 2 ^ shift) % full end
bits.countlz = function(n)
    local count = 32
    n %= full
    while n > 0 do
        count -= 1
        n = math.floor(n / 2)
    end
    return count
end

-- The JavaScript polyfill uses UTF-8 indices for string slicing.
local unicode = {}
function unicode.len(s)
    return select(2, string.gsub(s, "[^\128-\191]", ""))
end
function unicode.offset(s, n)
    if n < 0 then n += unicode.len(s) + 1 end
    for i in string.gmatch(s, "()[^\128-\191]") do
        n -= 1
        if n == 0 then return i end
    end
    return if n == 1 then #s + 1 else nil
end
function unicode.codepoint(s, i)
    i = i or 1
    local byte = string.byte(s, i)
    if byte < 128 then return byte end
    local size = if byte < 224 then 2 elseif byte < 240 then 3 else 4
    local value = byte % (2 ^ (7 - size))
    for j = 1, size - 1 do value = value * 64 + string.byte(s, i + j) % 64 end
    return value
end

local tags = setmetatable({}, { __mode = "k" })
local collection = {}
function collection:AddTag(item, tag)
    tags[item] = tags[item] or {}
    tags[item][tag] = true
end
function collection:RemoveTag(item, tag)
    if tags[item] then tags[item][tag] = nil end
end
function collection:GetTags(item)
    local list = {}
    for tag in tags[item] or {} do table.insert(list, tag) end
    return list
end

return {
    bit32 = bit32 or bits,
    utf8 = utf8 or unicode,
    newproxy = newproxy or function() return setmetatable({}, {}) end,
    debug = debug or {
        info = function(_, option)
            if option == "a" then return 0, true end
            if option == "l" then return 0 end
            return "Vortex", 0, ""
        end,
        traceback = function(message) return tostring(message or "") end,
        profilebegin = function() end,
        profileend = function() end,
    },
    CollectionService = collection,
    -- Only used for escaping diagnostic strings. No HTTP requests.
    HttpService = {
        UrlEncode = function(_, text)
            return (tostring(text):gsub("[^%w_.~-]", function(c)
                return string.format("%%%02X", string.byte(c))
            end))
        end,
        JSONEncode = function(_, text) return string.format("%q", tostring(text)) end,
    },
}
