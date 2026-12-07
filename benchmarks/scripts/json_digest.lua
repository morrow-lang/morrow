-- Decode a build config with a pure-Lua JSON parser, double `jobs`, add the `static`
-- feature for musl builds, and return the SHA-256 (global `sha256_hex`, loaded first from
-- sha256_lua55.lua or sha256_luajit.lua) of the canonical JSON in field order
-- name, version, features, jobs, musl. Standard Lua has no built-in JSON or SHA-256.
local byte, sub, find, char = string.byte, string.sub, string.find, string.char
local concat, format, tonumber, floor = table.concat, string.format, tonumber, math.floor

local ESCAPES = { [34] = '"', [92] = "\\", [47] = "/", [98] = "\b", [102] = "\f",
  [110] = "\n", [114] = "\r", [116] = "\t" }

local decode_value

local function skip_ws(s, i)
  return find(s, "[^ \t\r\n]", i) or #s + 1
end

local function utf8_char(cp)
  if cp < 0x80 then
    return char(cp)
  elseif cp < 0x800 then
    return char(0xC0 + floor(cp / 0x40), 0x80 + cp % 0x40)
  end
  return char(0xE0 + floor(cp / 0x1000), 0x80 + floor(cp / 0x40) % 0x40, 0x80 + cp % 0x40)
end

local function decode_string(s, i)
  -- s:byte(i) == '"'
  local parts, n = {}, 0
  i = i + 1
  while true do
    local j = find(s, '["\\%c]', i)
    if not j then
      error("unterminated string")
    end
    if j > i then
      n = n + 1
      parts[n] = sub(s, i, j - 1)
    end
    local c = byte(s, j)
    if c == 34 then
      return concat(parts), j + 1
    elseif c == 92 then
      local e = byte(s, j + 1)
      if e == 117 then
        local cp = tonumber(sub(s, j + 2, j + 5), 16)
        if not cp then
          error("bad \\u escape")
        end
        n = n + 1
        parts[n] = utf8_char(cp)
        i = j + 6
      else
        local esc = ESCAPES[e]
        if not esc then
          error("bad escape")
        end
        n = n + 1
        parts[n] = esc
        i = j + 2
      end
    else
      error("control character in string")
    end
  end
end

local function decode_object(s, i)
  local obj = {}
  i = skip_ws(s, i + 1)
  if byte(s, i) == 125 then
    return obj, i + 1
  end
  while true do
    if byte(s, i) ~= 34 then
      error("expected string key at " .. i)
    end
    local key
    key, i = decode_string(s, i)
    i = skip_ws(s, i)
    if byte(s, i) ~= 58 then
      error("expected ':' at " .. i)
    end
    obj[key], i = decode_value(s, i + 1)
    i = skip_ws(s, i)
    local c = byte(s, i)
    if c == 125 then
      return obj, i + 1
    elseif c ~= 44 then
      error("expected ',' or '}' at " .. i)
    end
    i = skip_ws(s, i + 1)
  end
end

local function decode_array(s, i)
  local arr, n = {}, 0
  i = skip_ws(s, i + 1)
  if byte(s, i) == 93 then
    return arr, i + 1
  end
  while true do
    n = n + 1
    arr[n], i = decode_value(s, i)
    i = skip_ws(s, i)
    local c = byte(s, i)
    if c == 93 then
      return arr, i + 1
    elseif c ~= 44 then
      error("expected ',' or ']' at " .. i)
    end
    i = i + 1
  end
end

function decode_value(s, i)
  i = skip_ws(s, i)
  local c = byte(s, i)
  if c == 123 then
    return decode_object(s, i)
  elseif c == 91 then
    return decode_array(s, i)
  elseif c == 34 then
    return decode_string(s, i)
  elseif c == 116 and sub(s, i, i + 3) == "true" then
    return true, i + 4
  elseif c == 102 and sub(s, i, i + 4) == "false" then
    return false, i + 5
  elseif c == 110 and sub(s, i, i + 3) == "null" then
    return nil, i + 4
  end
  local num = string.match(s, "^-?%d+%.?%d*[eE]?[-+]?%d*", i)
  if not num then
    error("unexpected character at " .. i)
  end
  return tonumber(num), i + #num
end

local function encode_string(s)
  return '"' .. string.gsub(s, '[%c"\\]', function(c)
    local b = byte(c)
    if b == 34 then return '\\"' end
    if b == 92 then return "\\\\" end
    if b == 10 then return "\\n" end
    if b == 13 then return "\\r" end
    if b == 9 then return "\\t" end
    return format("\\u%04x", b)
  end) .. '"'
end

local function check(cond, message)
  if not cond then
    error(message)
  end
end

function digest(text)
  local cfg = decode_value(text, 1)
  check(type(cfg) == "table", "expected an object")
  check(type(cfg.name) == "string", "name must be a string")
  check(type(cfg.version) == "string", "version must be a string")
  check(type(cfg.features) == "table", "features must be a list")
  check(type(cfg.jobs) == "number" and cfg.jobs % 1 == 0, "jobs must be an integer")
  check(type(cfg.musl) == "boolean", "musl must be a bool")

  local features = {}
  for i, feature in ipairs(cfg.features) do
    check(type(feature) == "string", "feature must be a string")
    features[i] = encode_string(feature)
  end
  if cfg.musl then
    features[#features + 1] = encode_string("static")
  end
  local canonical = concat({
    '{"name":', encode_string(cfg.name),
    ',"version":', encode_string(cfg.version),
    ',"features":[', concat(features, ","),
    '],"jobs":', format("%d", cfg.jobs * 2),
    ',"musl":', tostring(cfg.musl), "}",
  })
  return sha256_hex(canonical)
end
