--[[ Plugin tests without Lightroom: Lightroom's SDK modules are replaced by fakes.

Run from the repository root (Lua 5.1 / LuaJIT, like Lightroom):

    luajit apps/lr-plugin/tests/run.lua
]]

local PLUGIN = "apps/lr-plugin/Calotype.lrplugin/"
package.path = PLUGIN .. "?.lua;" .. package.path

-- ------------------------------------------------------------ Lightroom fakes

local fake = { files = {}, requests = {}, responses = {}, logs = {} }

local sdk = {
  LrPathUtils = {
    getStandardFilePath = function(name)
      return ({ appData = "C:/Users/test/AppData/Roaming", home = "C:/Users/test" })[name]
    end,
    child = function(base, part) return base .. "/" .. part end,
  },
  LrFileUtils = {
    exists = function(path) return fake.files[path] and "file" or false end,
    readFile = function(path) return fake.files[path] end,
  },
  LrHttp = {
    get = function(url, headers)
      fake.requests[#fake.requests + 1] = { method = "GET", url = url, headers = headers }
      return table.remove(fake.responses, 1)()
    end,
    post = function(url, body, headers, method)
      fake.requests[#fake.requests + 1] = { method = method, url = url, headers = headers, body = body }
      -- A batch of photos takes one queued answer per photo (tests queue "register a",
      -- "register b" …) and answers like the Bridge's batch route.
      if url:find("/v1/photos/batch", 1, true) then
        local photos = require("Json").decode(body).photos
        local out = {}
        for i, p in ipairs(photos) do
          local raw, response = table.remove(fake.responses, 1)()
          if response.status >= 300 then return raw, response end
          out[i] = { lr_catalog_uuid = p.lr_catalog_uuid, status = "pending" }
        end
        return require("Json").encode({ photos = out }), { status = 202 }
      end
      return table.remove(fake.responses, 1)()
    end,
  },
  LrLogger = function()
    return {
      enable = function() end,
      info = function(_, msg) fake.logs[#fake.logs + 1] = msg end,
      warn = function(_, msg) fake.logs[#fake.logs + 1] = msg end,
    }
  end,
  LrTasks = { sleep = function() end, pcall = pcall },
  LrStringUtils = { encodeBase64 = function(s) return "b64:" .. s end },
  LrDate = { currentTime = function() return 0 end },
  LrApplication = { versionString = function() return "15.0 (test)" end },
  LrApplicationView = { switchToModule = function() end },
  LrPrefs = { prefsForPlugin = function() return {} end },
  LrDevelopController = { setValue = function() end, getValue = function() end, selectTool = function() end },
  LrProgressScope = function()
    return { setCaption = function() end, setPortionComplete = function() end,
             setIndeterminate = function() end, isCanceled = function() return false end,
             done = function() end }
  end,
}

-- Lightroom's LOC: "$$$/Key=English default" with ^1..^9 placeholders and ^n line breaks.
function LOC(text, ...) -- luacheck: ignore (global, as in Lightroom)
  local args = { ... }
  local default = text:gsub("^%$%$%$/[^=]*=", "")
  default = default:gsub("%^n", "\n")
  return (default:gsub("%^(%d)", function(i) return tostring(args[tonumber(i)]) end))
end

function import(name) -- luacheck: ignore (global, as in Lightroom)
  return assert(sdk[name], "no fake for " .. name)
end

-- Like Lightroom's sandbox: no os.getenv. (Found in the first real Lightroom test.)
os.getenv = nil
sdk.LrDialogs = { message = function() end }

-- Like Lightroom: reading an undefined global is an error (found when the automation
-- channel silently failed to start). Writing new globals stays allowed.
local function strictGlobals()
  setmetatable(_G, { __index = function(_, name) error("undefined global " .. tostring(name), 2) end })
end

local Json = require "Json"
local BridgeClient = require "BridgeClient"
local PhotoData = require "PhotoData"
local JobWait = require "JobWait"

local CONFIG_PATH = "C:/Users/test/AppData/Roaming/Calotype/bridge.json"

local function respond(status, body)
  fake.responses[#fake.responses + 1] = function()
    return type(body) == "string" and body or Json.encode(body), { status = status }
  end
end

local function unreachable()
  fake.responses[#fake.responses + 1] = function() return nil, { error = { name = "connection refused" } } end
end

local function header(req, field)
  for _, h in ipairs(req.headers) do
    if h.field == field then return h.value end
  end
end

-- ------------------------------------------------------------ tiny harness

local passed, failed = 0, 0
local function test(name, fn)
  fake.files, fake.requests, fake.responses, fake.logs = {}, {}, {}, {}
  local ok, err = pcall(fn)
  if ok then
    passed = passed + 1
    print("ok   " .. name)
  else
    failed = failed + 1
    print("FAIL " .. name .. "\n     " .. tostring(err))
  end
end

local function eq(actual, expected, what)
  if actual ~= expected then
    error(string.format("%s: expected %s, got %s", what or "value", tostring(expected), tostring(actual)), 2)
  end
end

-- ------------------------------------------------------------ Json

test("json roundtrip of develop-settings-like data", function()
  local value = {
    Exposure2012 = 0.35, Temperature = 5600, Tint = -8, ProcessVersion = "15.4",
    AutoLateralCA = true, ToneCurvePV2012 = { 0, 0, 255, 255 },
    Look = Json.object({}), Name = 'Quote " and \\ backslash\nnewline',
  }
  local back = Json.decode(Json.encode(value))
  eq(back.Exposure2012, 0.35, "float")
  eq(back.Temperature, 5600, "integer")
  eq(back.Tint, -8, "negative")
  eq(back.ProcessVersion, "15.4", "string")
  eq(back.AutoLateralCA, true, "bool")
  eq(#back.ToneCurvePV2012, 4, "array length")
  eq(back.ToneCurvePV2012[3], 255, "array item")
  eq(Json.encode(back.Look), "{}", "empty object stays object")
  eq(back.Name, value.Name, "escapes")
end)

test("json encodes integers without decimals and arrays as arrays", function()
  eq(Json.encode({ 1, 2, 3 }), "[1,2,3]")
  eq(Json.encode({ a = 1, b = { 2.5 } }), '{"a":1,"b":[2.5]}')
  eq(Json.encode({}), "[]")
  eq(Json.encode(0 / 0), "null")
end)

test("json decodes unicode escapes, null and nesting", function()
  local v = Json.decode('{"t":"Gr\\u00fc\\u00dfe \\ud83d\\udcf7","n":null,"a":[{"x":-1.5e2}]}')
  eq(v.t, "Grüße 📷", "unicode")
  eq(v.n, Json.null, "null")
  eq(v.a[1].x, -150, "exponent")
end)

test("json rejects broken input", function()
  for _, bad in ipairs({ "{", '{"a":}', "[1,]", "tru", '{"a":1} x' }) do
    local ok = pcall(Json.decode, bad)
    eq(ok, false, "decode " .. bad)
  end
end)

-- ------------------------------------------------------------ BridgeClient

test("bridge config is found via the home folder when appData is not the roaming folder", function()
  local original = sdk.LrPathUtils.getStandardFilePath
  sdk.LrPathUtils.getStandardFilePath = function(name)
    return ({ appData = "C:/Users/test/AppData/Roaming/Adobe/Lightroom", home = "C:/Users/test" })[name]
  end
  fake.files[CONFIG_PATH] = Json.encode({ port = 47600, token = "t" })
  local cfg, err = BridgeClient.loadConfig()
  sdk.LrPathUtils.getStandardFilePath = original
  eq(err, nil, "error")
  eq(cfg.port, 47600, "port")
end)

test("bridge client sends token and reads JSON", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 47600, token = "secret", api_base_url = "http://srv" })
  respond(200, { status = "ok", version = "0.1.0" })
  local health, err = BridgeClient.health()
  eq(err, nil, "error")
  eq(health.version, "0.1.0", "version")
  eq(fake.requests[1].url, "http://127.0.0.1:47600/health", "url")
  eq(header(fake.requests[1], "X-Calotype-Token"), "secret", "token header")
end)

test("bridge client explains missing config, bridge down, rejected token, errors", function()
  local _, err = BridgeClient.health()
  assert(err:find("Start the Calotype Bridge app once"), err)

  fake.files[CONFIG_PATH] = Json.encode({ port = 47600, token = "secret" })
  unreachable()
  _, err = BridgeClient.health()
  assert(err:find("not running"), err)

  respond(401, { error = "missing or wrong X-Calotype-Token" })
  _, err = BridgeClient.profiles()
  assert(err:find("token mismatch"), err)

  respond(422, { error = "register these photos first" })
  _, err = BridgeClient.queueEdit({})
  assert(err:find("422") and err:find("register these photos first"), err)
end)

test("bridge client posts JSON bodies", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1234, token = "t" })
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  local job = BridgeClient.queueTrain({ schema_version = "bridge-train-v1", lr_catalog_uuids = { "a" } })
  eq(job.job_id, "j1", "job id")
  local req = fake.requests[1]
  eq(req.method, "POST", "method")
  eq(req.url, "http://127.0.0.1:1234/v1/jobs/train", "url")
  eq(Json.decode(req.body).lr_catalog_uuids[1], "a", "body")
end)

-- ------------------------------------------------------------ PhotoData

local function fakePhoto(uuid, fileFormat, settings)
  local raw = {
    uuid = uuid, fileFormat = fileFormat, path = "D:/Shoot/" .. uuid .. ".CR3",
    isoSpeedRating = 400, aperture = 2.8, focalLength = 85,
    rating = 4, pickStatus = -1, colorNameForLabel = "none",
  }
  return {
    getRawMetadata = function(_, key) return raw[key] end,
    getFormattedMetadata = function(_, key) return ({ cameraModel = "Canon EOS R5" })[key] end,
    getDevelopSettings = function() return settings or { Exposure2012 = 0.5, Temperature = 5200 } end,
    applied = nil,
    applyDevelopSettings = function(self, s) self.applied = s end,
  }
end

test("photo data maps file types and builds the bridge request", function()
  eq(PhotoData.formatType("RAW"), "raw")
  eq(PhotoData.formatType("DNG"), "raw")
  eq(PhotoData.formatType("JPG"), "jpeg_tiff")
  eq(PhotoData.formatType("VIDEO"), nil)

  local body, formatType = PhotoData.collect(fakePhoto("u1", "RAW"))
  eq(formatType, "raw", "format")
  eq(body.schema_version, "bridge-photo-v1", "schema")
  eq(body.file_path, "D:/Shoot/u1.CR3", "path")
  local json = Json.decode(Json.encode(body))
  eq(json.lr_develop_settings.Temperature, 5200, "settings")
  eq(json.exif_snapshot.camera, "Canon EOS R5", "exif")
  eq(json.lr_metadata.rating, 4, "rating")
  eq(json.lr_metadata.pick_status, -1, "rejected flag")
  eq(json.lr_metadata.color_label, nil, "label 'none' dropped")

  local none, reason = PhotoData.collect(fakePhoto("v1", "VIDEO"))
  eq(none, nil, "video skipped")
  assert(reason:find("VIDEO"), reason)

  local empty = Json.encode(PhotoData.collect(fakePhoto("u2", "JPG", {})))
  assert(empty:find('"lr_develop_settings":{}', 1, true), "empty settings stay an object: " .. empty)
end)

test("prepared settings switch white balance to custom", function()
  local s = PhotoData.prepareSettings({ Temperature = 5600, Exposure2012 = 0.2, Bogus = Json.null })
  eq(s.WhiteBalance, "Custom", "white balance")
  eq(s.Bogus, nil, "null dropped")
  eq(PhotoData.prepareSettings({ Exposure2012 = 0.2 }).WhiteBalance, nil, "untouched without WB")
  eq(PhotoData.prepareSettings({ ConvertToGrayscale = "True" }).ConvertToGrayscale, true, "XMP boolean")
end)

-- ------------------------------------------------------------ JobWait

local function fakeProgress(cancelAfter)
  local p = { captions = {}, calls = 0 }
  function p:isCanceled()
    self.calls = self.calls + 1
    return cancelAfter ~= nil and self.calls > cancelAfter
  end
  function p:setCaption(c) self.captions[#self.captions + 1] = c end
  function p:setPortionComplete() end
  function p:setIndeterminate() end
  return p
end

test("photo data reads decisions and EXIF with a pcall that may yield", function()
  -- Like Lightroom: a catalog read inside Lua's plain pcall fails ("Yielding is not allowed").
  local plainDepth = 0
  local realPcall = pcall
  _G.pcall = function(...)
    plainDepth = plainDepth + 1
    local r = { realPcall(...) }
    plainDepth = plainDepth - 1
    return unpack(r)
  end
  local photo = fakePhoto("y", "RAW")
  local inner = photo.getRawMetadata
  photo.getRawMetadata = function(self, key)
    if plainDepth > 0 then error("Yielding is not allowed within a C or metamethod call") end
    return inner(self, key)
  end
  package.loaded.PhotoData = nil
  local ok, fresh = realPcall(require, "PhotoData")
  _G.pcall = realPcall
  assert(ok, tostring(fresh))
  _G.pcall = function(...)
    plainDepth = plainDepth + 1
    local r = { realPcall(...) }
    plainDepth = plainDepth - 1
    return unpack(r)
  end
  local d = fresh.decisions(photo)
  _G.pcall = realPcall
  package.loaded.PhotoData = PhotoData
  eq(d.rating, 4, "rating read")
  eq(d.pick_status, -1, "pick flag read")
end)

test("register photos: in batches, one call per batch; an older Bridge gets one call per photo", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local batch = JobWait.BATCH
  JobWait.BATCH = 2
  for _ = 1, 3 do respond(202, { status = "pending" }) end
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW"), fakePhoto("c", "RAW") }
  local before = #fake.requests
  local reg = JobWait.registerPhotos(photos, fakeProgress())
  eq(#reg.uuids, 3, "all registered")
  eq(#fake.requests - before, 2, "two batches for three photos")
  assert(fake.requests[before + 1].url:find("/v1/photos/batch", 1, true), "batch route")
  eq(#Json.decode(fake.requests[before + 1].body).photos, 2, "first batch holds two")

  -- A Bridge without the batch route answers 404: then photo by photo.
  respond(404, { error = "not found" })
  for _ = 1, 3 do respond(202, { status = "pending" }) end
  before = #fake.requests
  reg = JobWait.registerPhotos(photos, fakeProgress())
  JobWait.BATCH = batch
  eq(#reg.uuids, 3, "all registered the old way")
  eq(#fake.requests - before, 4, "one refused batch, then three single calls")
  assert(fake.requests[before + 2].url:find("/v1/photos$"), "single route")
end)

test("register photos skips videos and collects formats", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  local photos = { fakePhoto("a", "RAW"), fakePhoto("v", "VIDEO"), fakePhoto("b", "DNG") }
  local reg = JobWait.registerPhotos(photos, fakeProgress())
  eq(#reg.uuids, 2, "registered")
  eq(#reg.skipped, 1, "skipped")
  eq(reg.formats.raw, true, "raw")
  eq(reg.photosByUuid.b, photos[3], "lookup")
end)

test("wait for job polls until completed and survives a bridge hiccup", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  respond(200, { job_id = "j", status = "waiting_for_photos" })
  unreachable()
  respond(200, { job_id = "j", status = "running" })
  respond(200, { job_id = "j", status = "completed", results = { { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3 } } } })
  local progress = fakeProgress()
  local job = JobWait.waitForJob("j", progress, "Editing")
  eq(job.status, "completed", "status")
  eq(job.results[1].lr_settings.Exposure2012, 0.3, "result")
  assert(progress.captions[#progress.captions]:find("Working on the server"), progress.captions[#progress.captions])
end)

test("wait for job stops on cancel", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  respond(200, { job_id = "j", status = "queued" })
  local job, err = JobWait.waitForJob("j", fakeProgress(1), "Training")
  eq(job, nil, "no job")
  eq(err, "canceled", "reason")
end)

-- ------------------------------------------------------------ translations

local function readFile(path)
  local f = assert(io.open(path, "rb"))
  local text = f:read("*a")
  f:close()
  return text
end

local function placeholders(text)
  local found = {}
  for d in text:gmatch("%^(%d)") do found[#found + 1] = d end
  table.sort(found)
  return table.concat(found, ",")
end

test("every UI text has a German translation with the same placeholders", function()
  local english = {}
  for _, file in ipairs({ "Info.lua", "BridgeClient.lua", "JobWait.lua", "Actions.lua", "TrainProfile.lua",
                          "ApplyProfile.lua", "BridgeStatus.lua", "AutomationCommands.lua", "CullPhotos.lua", "Retouch.lua",
                          "RetouchKinds.lua", "Fresh.lua", "Markers.lua", "ManageProfiles.lua" }) do
    local src = readFile(PLUGIN .. file)
    for key, value in src:gmatch('"(%$%$%$/Calotype/[%w/]+)=(.-[^\\])"') do english[key] = value end
  end
  local german = {}
  for key, value in readFile(PLUGIN .. "TranslatedStrings_de.txt"):gmatch('"(%$%$%$/Calotype/[%w/]+)=([^\n]-)"%s*\n') do
    german[key] = value
  end
  local count = 0
  for key, value in pairs(english) do
    count = count + 1
    assert(german[key], "missing German text for " .. key)
    eq(placeholders(german[key]), placeholders(value), "placeholders of " .. key)
  end
  for key in pairs(german) do assert(english[key], "German text without code: " .. key) end
  assert(count > 70, "found only " .. count .. " UI texts")
  eq(german["$$$/Calotype/Language"], "de", "language marker")
end)

-- ------------------------------------------------------------ automation commands

local function fakeCatalog(photos)
  local byUuid = {}
  for _, p in ipairs(photos) do byUuid[p:getRawMetadata("uuid")] = p end
  return {
    getPath = function() return "C:/test.lrcat" end,
    getAllPhotos = function() return photos end,
    findPhotoByUuid = function(_, uuid) return byUuid[uuid] end,
    batchGetRawMetadata = function(_, list, keys)
      local out = {}
      for _, p in ipairs(list) do
        local m = {}
        for _, k in ipairs(keys) do m[k] = p:getRawMetadata(k) end
        out[p] = m
      end
      return out
    end,
    withWriteAccessDo = function(_, _, fn) fn() end,
    setSelectedPhotos = function() end,
    -- Collections (culling): sets and collections keyed by "parent/name".
    sets = {},
    createCollectionSet = function(self, name, parent, _)
      local key = (parent and parent.key .. "/" or "") .. name
      self.sets[key] = self.sets[key] or { key = key, name = name, collections = {} }
      return self.sets[key]
    end,
    createCollection = function(_, name, set, _)
      set.collections[name] = set.collections[name] or {
        photos = {},
        removeAllPhotos = function(c) c.photos = {} end,
        addPhotos = function(c, list) for _, ph in ipairs(list) do c.photos[#c.photos + 1] = ph end end,
      }
      return set.collections[name]
    end,
  }
end

test("automation: ping, list, read and restore develop settings", function()
  local Commands = require "AutomationCommands"
  local photos = { fakePhoto("a", "RAW"), fakePhoto("v", "VIDEO"), fakePhoto("b", "JPG") }
  local catalog = fakeCatalog(photos)
  local ok, ping = Commands.run(catalog, { command = "ping", args = {} })
  eq(ok, true, "ping ok")
  eq(ping.photos, 3, "photo count")
  eq(ping.language, "en", "language marker")
  local _, list = Commands.run(catalog, { command = "list_photos", args = { format = "raw" } })
  eq(#list.photos, 1, "format filter")
  eq(list.photos[1].uuid, "a", "uuid")
  local _, dev = Commands.run(catalog, { command = "develop_settings", args = { uuids = { "a", "x" }, keys = { "Temperature" } } })
  eq(dev.settings.a.Temperature, 5200, "read settings")
  eq(dev.missing[1], "x", "missing uuid reported")
  local _, set = Commands.run(catalog, { command = "set_develop_settings", args = { settings = { a = { Exposure2012 = 0.7 } } } })
  eq(set.updated, 1, "restored")
  eq(photos[1].applied.Exposure2012, 0.7, "applied to photo")
end)

test("plugin channel: folders of the catalog as Shoots, depth-first with photo counts", function()
  local Commands = require "AutomationCommands"
  local function folder(_, name, path, n, children)
    local photos = {}
    for i = 1, n do photos[i] = fakePhoto(name .. i, "RAW") end
    return {
      getName = function() return name end,
      getPath = function() return path end,
      getPhotos = function(_, recursive) assert(recursive == false, "own photos only"); return photos end,
      getChildren = function() return children or {} end,
    }
  end
  local catalog = fakeCatalog({})
  catalog.getFolders = function()
    return {
      folder(1, "2026", "D:/Fotos/2026", 0, {
        folder(2, "Marryween", "D:/Fotos/2026/Marryween", 3),
        folder(3, "Kita", "D:/Fotos/2026/Kita", 2),
      }),
    }
  end
  local ok, r = Commands.run(catalog, { command = "folders", args = {} }, { tests = false })
  eq(ok, true, "folders is a window command")
  eq(#r.folders, 3, "every folder")
  eq(r.folders[2].name, "Marryween", "depth-first")
  eq(r.folders[2].parent, 1, "parent id")
  eq(r.folders[2].depth, 1, "depth")
  eq(r.folders[2].photos, 3, "own photos")
  eq(r.catalog, "C:/test.lrcat", "catalog path")
end)

test("plugin channel: a Shoot's photos with their state keys, and Lightroom's thumbnails", function()
  local Commands = require "AutomationCommands"
  local a = fakePhoto("a", "RAW", { Exposure2012 = 0.3, Temperature = 5100, Clarity2012 = 9 })
  local b = fakePhoto("b", "JPG")
  a.requestJpegThumbnail = function(_, w, h, cb) cb("jpeg-a-" .. w .. "x" .. h); return {} end
  b.requestJpegThumbnail = function(_, _, _, cb) cb(nil, "no preview"); return {} end
  local catalog = fakeCatalog({ a, b })
  local shoot = {
    getPath = function() return "D:/Shoot" end,
    getChildren = function() return {} end,
    getPhotos = function() return { b, a } end,
  }
  catalog.getFolders = function()
    return { { getPath = function() return "D:" end, getChildren = function() return { shoot } end } }
  end
  local times = { a = 100, b = 200 }
  catalog.batchGetRawMetadata = function(_, list, keys)
    local out = {}
    for _, p in ipairs(list) do
      local m = {}
      for _, k in ipairs(keys) do m[k] = p:getRawMetadata(k) end
      m.dateTimeOriginal = times[m.uuid]
      out[p] = m
    end
    return out
  end
  catalog.batchGetFormattedMetadata = function(_, list)
    local out = {}
    for _, p in ipairs(list) do out[p] = { fileName = p:getRawMetadata("uuid") .. ".CR3" } end
    return out
  end

  local ok, r = Commands.run(catalog, { command = "folder_photos", args = { path = "D:/Shoot" } }, { tests = false })
  eq(ok, true, "folder_photos is a window command: " .. tostring(r and r.error))
  eq(#r.photos, 2, "both photos")
  eq(r.photos[1].uuid, "a", "capture order")
  eq(r.photos[1].format_type, "raw", "format type")
  eq(r.photos[1].settings.Exposure2012, 0.3, "state key")
  eq(r.photos[1].settings.Clarity2012, nil, "only the state keys")
  eq(r.photos[1].label, "none", "colour label (for the accepted marker)")
  ok, r = Commands.run(catalog, { command = "folder_photos", args = { path = "D:/Nope" } }, { tests = false })
  eq(ok, false, "unknown folder is an error")

  ok, r = Commands.run(catalog, { command = "thumbnails", args = { uuids = { "a", "b", "x" }, size = 5000 } },
    { tests = false })
  eq(ok, true, "thumbnails is a window command")
  eq(r.thumbnails.a, "b64:jpeg-a-640x640", "base64, size capped")
  eq(r.thumbnails.b, nil, "no preview: left out")
end)

test("plugin channel: test commands only in test mode", function()
  local Commands = require "AutomationCommands"
  local catalog = fakeCatalog({ fakePhoto("a", "RAW") })
  local write = { command = "set_develop_settings", args = { settings = { a = { Exposure2012 = 1 } } } }
  local ok, r = Commands.run(catalog, write, { tests = false })
  eq(ok, false, "refused without automation")
  assert(r.error:find("unknown"), r.error)
  ok = Commands.run(catalog, write, { tests = true })
  eq(ok, true, "allowed with automation")
  ok = Commands.run(catalog, { command = "ping", args = {} }, { tests = false })
  eq(ok, true, "ping is a window command")
end)

test("automation: refuses unknown commands and reports errors instead of crashing", function()
  local Commands = require "AutomationCommands"
  local catalog = fakeCatalog({})
  local ok, r = Commands.run(catalog, { command = "run", args = {} })
  eq(ok, false, "run is not a command")
  assert(r.error:find("unknown"), r.error)
  ok, r = Commands.run(catalog, { command = "os.execute", args = {} })
  eq(ok, false, "unknown command")
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  unreachable()
  ok, r = Commands.run(catalog, { command = "apply", args = { profile = "X", uuids = {} } })
  eq(ok, false, "bridge down is an error result")
  assert(r.error:find("not running"), r.error)
end)

test("automation: apply runs the same flow as the menu and writes the results", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW") }
  local catalog = fakeCatalog(photos)
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })  -- register a
  respond(202, { status = "pending" })  -- register b
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  respond(200, { job_id = "j1", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3, Temperature = 5600 } },
    { lr_catalog_uuid = "b", lr_settings = { Exposure2012 = -0.2 } },
  } })
  local ok, r = Commands.run(catalog, { command = "apply", args = { profile = "Test", uuids = { "a", "b" } } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  eq(r.applied, 2, "applied")
  eq(photos[1].applied.Temperature, 5600, "settings written")
  eq(photos[1].applied.WhiteBalance, "Custom", "white balance custom")
  eq(Json.decode(fake.requests[3].body).profile_id, "p1", "edit job for the chosen profile")
end)

test("plugin channel: a running command's progress reaches the Bridge for the window", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local photos = { fakePhoto("a", "RAW") }
  local catalog = fakeCatalog(photos)
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })                                   -- register a
  respond(202, { job_id = "j1", status = "waiting_for_photos" })          -- edit job
  respond(204, "")                                                        -- progress
  respond(200, { job_id = "j1", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3 } } } })
  local ok, r = Commands.run(catalog, { id = 7, command = "apply", args = { profile = "Test", uuids = { "a" } } },
    { tests = false })
  eq(ok, true, "apply ok: " .. tostring(r and r.error))
  local progress
  for _, req in ipairs(fake.requests) do
    if req.url:find("/v1/plugin/commands/7/progress", 1, true) then progress = Json.decode(req.body) end
  end
  assert(progress, "progress posted for command 7")
  eq(type(progress), "table", "an object")
  eq(progress.done, nil, "indeterminate while the job runs")
end)

test("apply with straighten: crop for uncropped photos, own crops counted as kept", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local own = { Exposure2012 = 0.1, CropAngle = 1.2, CropLeft = 0.02, CropTop = 0, CropRight = 0.98, CropBottom = 1 }
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW", own) }
  local catalog = fakeCatalog(photos)
  local function crop()
    return { Exposure2012 = 0.3, CropAngle = 2, CropLeft = 0.036, CropTop = 0, CropRight = 0.964,
             CropBottom = 1, HasCrop = true }
  end
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j2", status = "waiting_for_photos" })
  respond(200, { job_id = "j2", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = crop() },
    -- The server leaves our crop out for a photo with its own and says so.
    { lr_catalog_uuid = "b", lr_settings = { Exposure2012 = 0.3 }, kept_crop = true },
  } })
  local ok, r = Commands.run(catalog, { command = "apply",
    args = { profile = "Test", uuids = { "a", "b" }, straighten = true } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  eq(Json.decode(fake.requests[#fake.requests - 1].body).straighten, true, "straighten requested")
  eq(photos[1].applied.CropAngle, 2, "uncropped photo straightened")
  eq(photos[2].applied.CropAngle, nil, "own crop untouched")
  eq(photos[2].applied.Exposure2012, 0.3, "but still edited")
  eq(r.straightened, 1, "count straightened")
  eq(r.kept_crop, 1, "count kept")
end)

test("apply from zero: every photo reset first, masks off, snapshot kept, then the results", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local function photo(uuid, settings)
    local p = fakePhoto(uuid, "RAW", settings)
    p.writes, p.snapshots = {}, {}
    p.getDevelopSettings = function() return settings end
    p.applyDevelopSettings = function(_, s)
      p.writes[#p.writes + 1] = s
      for k, v in pairs(s) do settings[k] = v end
    end
    p.getDevelopSnapshots = function() return p.snapshots end
    p.createDevelopSnapshot = function(_, name) p.snapshots[#p.snapshots + 1] = { name = name } end
    return p
  end
  local a = photo("a", { Exposure2012 = 0.8, ColorGradeMidtoneSat = 13, GrainAmount = 20, GlowAmount = 30,
    CropAngle = 1.5, CropLeft = 0.1, CropTop = 0, CropRight = 0.9, CropBottom = 1, WhiteBalance = "Custom",
    Temperature = 6100, MaskGroupBasedCorrections = { { CorrectionName = "own mask" } } })
  local b = photo("b", { Exposure2012 = 0, WhiteBalance = "As Shot" })
  local catalog = fakeCatalog({ a, b })
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j9", status = "waiting_for_photos" })
  respond(200, { job_id = "j9", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3, CropAngle = 2, CropLeft = 0.03, CropTop = 0,
                                              CropRight = 0.97, CropBottom = 1, HasCrop = true } },
    { lr_catalog_uuid = "b", lr_settings = { Exposure2012 = -0.2 } },
  } })
  local ok, r = Commands.run(catalog, { command = "apply",
    args = { profile = "Test", uuids = { "a", "b" }, fresh = true, straighten = true, learn_from_edits = true } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  eq(r.reset, 2, "both photos reset")
  assert(a.snapshots[1].name:find("^Calotype: before reset %d%d%d%d%-"), "the state before is kept as a dated snapshot: " .. tostring(a.snapshots[1].name))
  eq(next(a.writes[1].MaskGroupBasedCorrections), nil, "first write only takes the masks off")
  eq(a.writes[1].Exposure2012, nil, "... and nothing else")
  eq(a.writes[2].ColorGradeMidtoneSat, 0, "second write: the old look is gone")
  eq(a.writes[2].GrainAmount, 0, "grain off")
  eq(a.writes[2].GlowAmount, 0, "glow off")
  eq(a.writes[2].WhiteBalance, "As Shot", "white balance back to the camera's")
  eq(a.writes[2].ToneCurvePV2012Red[4], 255, "channel curves linear")
  eq(#b.writes, 2, "a photo without masks: reset and result only")
  local registered = Json.decode(fake.requests[2].body).photos[1]
  eq(registered.lr_develop_settings.Exposure2012, 0, "the Bridge sees the reset photo, not the old edit")
  local job = Json.decode(fake.requests[3].body)
  eq(job.learn_from_edits, nil, "nothing to learn from after a reset")
  eq(a.writes[3].Exposure2012, 0.3, "then the result")
  eq(a.writes[3].CropAngle, 2, "and the photo is straightened: its old crop is gone")
  eq(r.straightened, 1, "count straightened")
end)

test("apply from zero without a profile: refused with a clear hint, nothing reset", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local p = fakePhoto("a", "RAW", { Exposure2012 = 0.5 })
  respond(200, {})
  local ok, r = Commands.run(fakeCatalog({ p }), { command = "apply",
    args = { uuids = { "a" }, fresh = true, learn_from_edits = true } })
  eq(ok, true, "command ran: " .. tostring(r.error))
  eq(r.ok, false, "refused")
  assert(tostring(r.title):find("needs a profile"), tostring(r.title))
  eq(p.applied, nil, "nothing written")
end)

test("apply learning from edits: flag sent, edited photos stay as they are", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local mine = { Exposure2012 = 0.8, Contrast2012 = 20 }
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW", mine) }
  local catalog = fakeCatalog(photos)
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j3", status = "waiting_for_photos" })
  respond(200, { job_id = "j3", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.8, Contrast2012 = 20 } },
  } })
  local ok, r = Commands.run(catalog, { command = "apply",
    args = { profile = "Test", uuids = { "a", "b" }, learn_from_edits = true } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  eq(Json.decode(fake.requests[#fake.requests - 1].body).learn_from_edits, true, "flag sent")
  eq(photos[1].applied.Exposure2012, 0.8, "untouched photo edited")
  eq(photos[2].applied, nil, "example photo untouched")
  eq(r.applied, 1, "one applied")
end)

test("apply without profile: only the edited photos set the look", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local mine = { Exposure2012 = 0.8, Contrast2012 = 20 }
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW", mine) }
  local catalog = fakeCatalog(photos)
  respond(200, {})                                   -- no trained profile at all
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j3", status = "waiting_for_photos" })
  respond(200, { job_id = "j3", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.8, Contrast2012 = 20 } },
  } })
  local ok, r = Commands.run(catalog, { command = "apply",
    args = { uuids = { "a", "b" }, learn_from_edits = true } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  local sent = Json.decode(fake.requests[#fake.requests - 1].body)
  eq(sent.profile_id, nil, "no profile sent")
  eq(sent.format_type, "raw", "file type sent")
  eq(sent.learn_from_edits, true, "learns from edits")
  eq(photos[1].applied.Exposure2012, 0.8, "untouched photo edited")
  eq(photos[2].applied, nil, "example photo untouched")
end)

local function applyFailingWith(job)
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local catalog = fakeCatalog({ fakePhoto("a", "RAW") })
  respond(200, {})
  respond(202, { status = "pending" })
  respond(202, { job_id = "j3", status = "waiting_for_photos" })
  job.job_id, job.status = "j3", "failed"
  respond(200, job)
  local ok, r = Commands.run(catalog, { command = "apply", args = { uuids = { "a" }, learn_from_edits = true } })
  eq(ok, true, "returns a result: " .. tostring(r.error))
  eq(r.ok, false, "not applied")
  return r
end

test("apply without profile and nothing edited: a clear hint, picked by the failure code", function()
  local r = applyFailingWith({ failure_code = "no_examples", last_error = "server job failed: NoExamplesError: …" })
  eq(r.title, "Nothing to learn from", "a clear hint, not the raw server error")
  r = applyFailingWith({ failure_code = "processing_error",
    last_error = "server job failed: KeyError: 'no edited photos'" })
  eq(r.title, "Editing failed", "the code wins over the text")
end)

test("older servers without a failure code: the hint still comes from the reason's text", function()
  local r = applyFailingWith({ failure_code = Json.null,
    last_error = "ValueError: no edited photos in the selection to learn the look from" })
  eq(r.title, "Nothing to learn from", "text match as before")
end)

test("apply with consistent series sends the option, only when asked", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  for _, wanted in ipairs({ true, false }) do
    local catalog = fakeCatalog({ fakePhoto("a", "RAW") })
    respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
    respond(202, { status = "pending" })
    respond(202, { job_id = "j4", status = "waiting_for_photos" })
    respond(200, { job_id = "j4", status = "completed", results = {
      { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3 } },
    } })
    local ok, r = Commands.run(catalog, { command = "apply",
      args = { profile = "Test", uuids = { "a" }, consistent_series = wanted } })
    eq(ok, true, "apply ok: " .. tostring(r.error))
    local sent = Json.decode(fake.requests[#fake.requests - 1].body)
    eq(sent.consistent_series, wanted or nil, "consistent_series sent only when asked")
  end
end)

test("settings with masks reach Lightroom without JSON metatables", function()
  local decoded = Json.decode('{"MaskGroupBasedCorrections": [{"CorrectionName": "Calotype subject",'
    .. ' "LocalShadows2012": 0.4, "CorrectionMasks": [{"What": "Mask/Image", "MaskDigest": null}]}],'
    .. ' "Exposure2012": 0.5}')
  local s = PhotoData.prepareSettings(decoded)
  local g = s.MaskGroupBasedCorrections[1]
  eq(getmetatable(g), nil, "mask group is a plain table")
  eq(getmetatable(g.CorrectionMasks[1]), nil, "mask is a plain table")
  eq(g.CorrectionMasks[1].MaskDigest, nil, "JSON null dropped")
  eq(g.LocalShadows2012, 0.4, "values kept")
  eq(s.Exposure2012, 0.5, "flat values kept")
end)

test("cull: decisions become collections, nothing else is touched", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local photos = { fakePhoto("a", "RAW"), fakePhoto("b", "RAW"), fakePhoto("c", "JPG") }
  local catalog = fakeCatalog(photos)
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j3", status = "waiting_for_photos" })
  respond(200, { job_id = "j3", status = "completed", results = {
    { lr_catalog_uuid = "a", bucket = "keep", score = 0.8, reason = "+ eyes open", method = "learned" },
    { lr_catalog_uuid = "b", bucket = "reject", score = 0.1, reason = "- eyes closed", method = "learned" },
    { lr_catalog_uuid = "c", bucket = "uncertain", score = 0.5, reason = "+ smiling", method = "learned" },
  } })
  local ok, r = Commands.run(catalog, { command = "cull", args = { uuids = { "a", "b", "c" }, set_name = "T" } })
  eq(ok, true, "cull ok: " .. tostring(r.error))
  eq(Json.decode(fake.requests[#fake.requests - 1].body).schema_version, "bridge-cull-v1", "cull request")
  eq(Json.decode(fake.requests[#fake.requests - 1].body).catalog_path, "C:/test.lrcat", "catalog path for Lightroom's scores")
  eq(r.counts.keep, 1, "keep")
  eq(r.counts.reject, 1, "reject")
  eq(r.method, "learned", "method")
  local set = catalog.sets["Calotype/T"]
  assert(set, "collection set Calotype > T")
  eq(set.collections["1 Keep"].photos[1], photos[1], "keeper in Keep")
  eq(set.collections["3 Sort out"].photos[1], photos[2], "reject in Sort out")
  eq(photos[1].applied, nil, "develop settings untouched")
end)

test("retouch kinds: the plugin's list is the manifest's (ids, titles, order)", function()
  local Retouch = require "Retouch"
  local manifest = Json.decode(readFile("presets/retouch/retouch.json"))
  eq(#Retouch.ITEMS, #manifest, "as many kinds as presets")
  for i, kind in ipairs(manifest) do
    eq(Retouch.ITEMS[i].id, kind.id, "id " .. i)
    eq(Retouch.ITEMS[i].title, kind.title, "title of " .. kind.id)
  end
end)

test("retouch: masks added, empty ones removed, snapshot kept, re-apply replaces", function()
  local Retouch = require "Retouch"
  local function preset(id)
    return { getSetting = function() return { MaskGroupBasedCorrections = {
      { CorrectionName = "Calotype " .. id, CorrectionMasks = { { What = "Mask/Image" } } } } } end }
  end
  sdk.LrApplication.developPresetFolders = function()
    return { { getDevelopPresets = function() return { preset("subject"), preset("sky"), { getSetting = function() return {} end } } end } }
  end
  local own = { CorrectionName = "My dodge", CorrectionMasks = { { MaskDigest = "ABC" } } }
  local settings = { MaskGroupBasedCorrections = { own } }
  local snapshots = {}
  local photo = {
    getDevelopSettings = function() return settings end,
    applyDevelopSettings = function(_, s) for k, v in pairs(s) do settings[k] = v end end,
    applyDevelopPreset = function(_, p)
      local g = p:getSetting().MaskGroupBasedCorrections[1]
      local copy = { CorrectionName = g.CorrectionName, CorrectionMasks = { { What = "Mask/Image" } } }
      table.insert(settings.MaskGroupBasedCorrections, copy)
    end,
    updateAISettings = function()
      for _, g in ipairs(settings.MaskGroupBasedCorrections) do
        for _, m in ipairs(g.CorrectionMasks) do
          if g.CorrectionName == "Calotype sky" then m.ErrorReason = 1 elseif not m.MaskDigest then m.MaskDigest = "D" end
        end
      end
    end,
    getDevelopSnapshots = function() return snapshots end,
    createDevelopSnapshot = function(_, name) snapshots[#snapshots + 1] = { name = name, snapshotID = "s1" } end,
  }
  local catalog = { withWriteAccessDo = function(_, _, fn) fn() end }
  local presets = Retouch.findPresets()
  assert(presets.subject and presets.sky and not presets.skin, "presets found by correction name")
  for run = 1, 2 do
    Retouch.prepare(photo, { "subject", "sky", "skin" })
    eq(Retouch.apply(photo, presets, { "subject", "sky", "skin" }), 2, "two of three presets installed")
    local found, removed, pending = Retouch.finish(catalog, { photo })
    eq(found, 1, "subject found (run " .. run .. ")")
    eq(removed, 1, "empty sky removed (run " .. run .. ")")
    eq(#pending, 0, "nothing pending")
  end
  local names = {}
  for _, g in ipairs(settings.MaskGroupBasedCorrections) do names[#names + 1] = g.CorrectionName end
  eq(table.concat(names, ","), "My dodge,Calotype subject", "own mask kept, ours not duplicated")
  eq(#snapshots, 1, "one snapshot of the original")
  -- A later run that adds only the subject keeps our mask of another kind from an earlier run
  -- (found in a real Lightroom run: learned subject + background cost three photos their sky).
  table.insert(settings.MaskGroupBasedCorrections,
    { CorrectionName = "Calotype eyes", CorrectionMasks = { { What = "Mask/Image", MaskDigest = "D" } } })
  Retouch.prepare(photo, { "subject" })
  Retouch.apply(photo, presets, { "subject" })
  Retouch.finish(catalog, { photo })
  names = {}
  for _, g in ipairs(settings.MaskGroupBasedCorrections) do names[#names + 1] = g.CorrectionName end
  eq(table.concat(names, ","), "My dodge,Calotype eyes,Calotype subject", "our mask of another kind stays")
end)

test("apply with learned mask strengths: their masks are added, detected, then get the values", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local function preset(id)
    return { getSetting = function() return { MaskGroupBasedCorrections = {
      { CorrectionName = "Calotype " .. id, LocalShadows2012 = 0.12, LocalClarity2012 = 0.04,
        CorrectionMasks = { { What = "Mask/Image" } } } } } end }
  end
  sdk.LrApplication.developPresetFolders = function()
    return { { getDevelopPresets = function() return { preset("subject"), preset("sky") } end } }
  end
  local photo = fakePhoto("a", "RAW")
  local settings = { Exposure2012 = 0, MaskGroupBasedCorrections = {} }
  local order = {}
  photo.getDevelopSettings = function() return settings end
  photo.applyDevelopSettings = function(_, s)
    if s.MaskGroupBasedCorrections then
      order[#order + 1] = "values"
      for _, g in ipairs(s.MaskGroupBasedCorrections) do
        assert(g.CorrectionMasks[1].MaskDigest, "values only on detected masks")
      end
    end
    for k, v in pairs(s) do settings[k] = v end
  end
  photo.applyDevelopPreset = function(_, p)
    order[#order + 1] = "preset"
    local g = p:getSetting().MaskGroupBasedCorrections[1]
    local copy = {}
    for k, v in pairs(g) do copy[k] = v end
    copy.CorrectionMasks = { { What = "Mask/Image" } }
    table.insert(settings.MaskGroupBasedCorrections, copy)
  end
  photo.updateAISettings = function()
    order[#order + 1] = "detect"
    for _, g in ipairs(settings.MaskGroupBasedCorrections) do g.CorrectionMasks[1].MaskDigest = "D" end
  end
  photo.getDevelopSnapshots = function() return {} end
  local catalog = fakeCatalog({ photo })
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  respond(200, { job_id = "j1", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3 },
      retouch = { subject = { LocalShadows2012 = 0.16, LocalHighlights2012 = -0.18 } } },
  } })
  local ok, r = Commands.run(catalog, { command = "apply", args = { profile = "Test", uuids = { "a" } } })
  eq(ok, true, "apply ok: " .. tostring(r.error))
  eq(r.masks.added, 1, "only the learned kind added (no retouch chosen)")
  eq(r.masks.learned, 1, "learned values set")
  eq(table.concat(order, ","), "preset,detect,values", "values after the detection")
  local g = settings.MaskGroupBasedCorrections[1]
  eq(g.CorrectionName, "Calotype subject", "our subject mask")
  eq(g.LocalShadows2012, 0.16, "learned shadows")
  eq(g.LocalHighlights2012, -0.18, "learned highlights")
  eq(g.LocalClarity2012, 0, "preset value the photographer does not use is reset")
  assert(tostring(r.text):find("Lift subject", 1, true), "note names the learned mask: " .. tostring(r.text))
end)

-- ------------------------------------------------------------ syntax of UI scripts

test("look presets: the photographer's presets listed, their look sent with apply", function()
  local LookPresets = require "LookPresets"
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local function preset(uuid, name, settings)
    return { getUuid = function() return uuid end, getName = function() return name end,
             getSetting = function() return settings end }
  end
  local jewel = { GrainAmount = 25, ToneCurvePV2012 = { 0, 12, 255, 240 }, ConvertToGrayscale = false,
                  CameraProfile = "Default Profile",
                  MaskGroupBasedCorrections = { { CorrectionName = "x" } } }
  sdk.LrApplication.developPresetFolders = function()
    return {
      { getName = function() return "F&R Jewels" end,
        getDevelopPresets = function() return { preset("u2", "Opal", jewel), preset("u1", "Aventurine", jewel) } end },
      { getName = function() return "Calotype Retouch" end,
        getDevelopPresets = function() return { preset("r1", "Lift subject", {}) } end },
    }
  end
  local items = LookPresets.items()
  eq(#items, 2, "retouch presets are no look")
  eq(items[1].title, "F&R Jewels / Aventurine", "sorted, with folder")
  local look, name = LookPresets.settings("u2")
  eq(name, "Opal", "found by uuid")
  eq(look.GrainAmount, 25, "plain value")
  eq(look.ToneCurvePV2012[2], 12, "tone curve kept")
  eq(look.ConvertToGrayscale, false, "booleans kept")
  eq(look.MaskGroupBasedCorrections, nil, "masks left out")
  eq(look.CameraProfile, nil, "placeholder camera profile left out")
  eq(LookPresets.settings("nope"), nil, "unknown preset")

  local photo = fakePhoto("a", "RAW")
  local catalog = fakeCatalog({ photo })
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  respond(200, { job_id = "j1", status = "completed", results = {
    { lr_catalog_uuid = "a", lr_settings = { Exposure2012 = 0.3, GrainAmount = 25 } } } })
  local ok = Commands.run(catalog, { command = "apply", args = { profile = "Test", uuids = { "a" }, look = "Opal" } })
  assert(ok, "apply ran")
  local sent = Json.decode(fake.requests[#fake.requests - 1].body)
  eq(sent.base_preset.GrainAmount, 25, "the look goes with the edit job")
  eq(sent.base_preset.MaskGroupBasedCorrections, nil, "without masks")
  respond(200, { { profile_id = "p1", name = "Test", genre = "event", format_type = "raw", status = "ready", version = 1 } })
  local okBad, err = Commands.run(catalog, { command = "apply", args = { profile = "Test", uuids = { "a" }, look = "nope" } })
  assert(not okBad and tostring(err.error):find("no develop preset", 1, true), "unknown look refused: " .. tostring(err.error))
end)

test("virtual copies: one per selected photo, mapped back to the original", function()
  local Commands = require "AutomationCommands"
  local a, b = fakePhoto("a", "RAW"), fakePhoto("b", "RAW")
  local catalog = fakeCatalog({ a, b })
  local selected, named
  catalog.setSelectedPhotos = function(_, _, list) selected = list end
  catalog.createVirtualCopies = function(_, name)
    named = name
    local out = {}
    for _, p in ipairs(selected) do
      local id = p:getRawMetadata("uuid")
      out[#out + 1] = { getRawMetadata = function(_, k)
        return ({ uuid = id .. "-bw", masterPhoto = p })[k] end }
    end
    return out
  end
  local ok, r = Commands.run(catalog, { command = "virtual_copies", args = { uuids = { "a", "b", "x" }, name = "SW" } })
  assert(ok, "ran: " .. tostring(r and r.error))
  eq(named, "SW", "copy name")
  eq(r.copies.a, "a-bw", "copy of a")
  eq(r.copies.b, "b-bw", "copy of b")
  eq(r.missing[1], "x", "unknown photo reported")
end)

-- ------------------------------------------------------------ one living profile

-- A photo with the photographer's colour label and stars.
local function markedPhoto(uuid, label, rating)
  local photo = fakePhoto(uuid, "RAW")
  local base = photo.getRawMetadata
  photo.getRawMetadata = function(self, key)
    if key == "colorNameForLabel" then return label end
    if key == "rating" then return rating end
    return base(self, key)
  end
  return photo
end

local function requestTo(path, method)
  for _, req in ipairs(fake.requests) do
    if req.url:find(path, 1, true) and (method == nil or req.method == method) then return req end
  end
end

test("markers: the photographer's choice, read from each photo's label or stars", function()
  local Markers = require "Markers"
  local items = Markers.items()
  eq(#items, 11, "none, five colours, one to five stars")
  eq(items[1].value, "none", "no marker first")
  for _, item in ipairs(items) do
    eq(Markers.toValue(Markers.fromValue(item.value)), item.value, "round trip of " .. item.value)
  end
  eq(Markers.fromValue("label:green").value, "green", "label")
  eq(Markers.fromValue("rating:4").min, 4, "rating")
  eq(Markers.fromValue("garbage").kind, "none", "unknown is none")
  eq(Markers.toValue(nil), "none", "a profile without marker")
  eq(Markers.toValue(Json.null), "none", "null from the server")

  local green, red, rated = markedPhoto("g", "green", 2), markedPhoto("r", "red", 5), markedPhoto("n", "none", 4)
  eq(Markers.isAccepted({ kind = "label", value = "green" }, green), true, "green label")
  eq(Markers.isAccepted({ kind = "label", value = "green" }, red), false, "other label")
  eq(Markers.isAccepted({ kind = "rating", min = 4 }, rated), true, "four stars")
  eq(Markers.isAccepted({ kind = "rating", min = 4 }, green), false, "two stars")
  eq(Markers.isAccepted({ kind = "none" }, red), false, "no marker, nothing accepted")
  local uuids = Markers.acceptedUuids({ kind = "rating", min = 4 }, { "g", "r", "n" }, { g = green, r = red, n = rated })
  eq(table.concat(uuids, ","), "r,n", "in order")
end)

test("keep training: profile, marker and accepted photos reach the Bridge", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  sdk.LrApplication.developPresetFolders = function()
    return { { getName = function() return "Import" end, getDevelopPresets = function()
      return { { getUuid = function() return "imp" end, getName = function() return "Wedding import" end,
                 getSetting = function() return { Highlights2012 = -100, Contrast2012 = 0, GrainAmount = 10 } end } }
    end } }
  end
  local photos = { markedPhoto("a", "green", 0), markedPhoto("b", "none", 5), markedPhoto("c", "green", 1) }
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { status = "pending" })
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  respond(200, { job_id = "j1", status = "completed", profile_id = "p1" })
  local ok, r = Commands.run(fakeCatalog(photos), { command = "train", args = {
    uuids = { "a", "b", "c" }, name = "Matte", genre = "wedding", profile_id = "p1",
    marker = { kind = "label", value = "green" }, import_preset = "Wedding import" } })
  eq(ok, true, "train ok: " .. tostring(r.error))
  local body = Json.decode(requestTo("/v1/jobs/train", "POST").body)
  eq(body.profile_id, "p1", "keeps training this profile")
  eq(body.accepted_marker.kind, "label", "marker kind")
  eq(body.accepted_marker.value, "green", "marker value")
  eq(table.concat(body.accepted_lr_catalog_uuids, ","), "a,c", "the green photos are accepted")
  eq(body.untouched.Highlights2012, -100, "the import preset's value is a placeholder")
  eq(body.untouched.Contrast2012, nil, "a neutral 0 is no placeholder")
  eq(body.untouched.GrainAmount, nil, "only sliders")
end)

test("train without a marker sends no accepted photos", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local photos = { markedPhoto("a", "green", 5), markedPhoto("b", "green", 5), markedPhoto("c", "green", 5) }
  for _ = 1, 3 do respond(202, { status = "pending" }) end
  respond(202, { job_id = "j1", status = "waiting_for_photos" })
  respond(200, { job_id = "j1", status = "completed", profile_id = "p1" })
  local ok, r = Commands.run(fakeCatalog(photos), { command = "train", args = {
    uuids = { "a", "b", "c" }, name = "New", marker = { kind = "none" } } })
  eq(ok, true, "train ok: " .. tostring(r.error))
  local body = Json.decode(requestTo("/v1/jobs/train", "POST").body)
  eq(body.accepted_lr_catalog_uuids, nil, "nothing accepted")
  eq(body.accepted_marker.kind, "none", "the choice still reaches the profile")
  eq(body.profile_id, nil, "a new profile")
end)

test("manage profiles: rename and delete through the Bridge", function()
  local Commands = require "AutomationCommands"
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t" })
  local listed = { { profile_id = "p1", name = "Matte", genre = "wedding", format_type = "raw", status = "ready",
                     version = 2, accepted_marker = { kind = "rating", min = 4 } },
                   { profile_id = "p2", name = "Draft", genre = "event", format_type = "raw", status = "failed", version = 1 } }
  local catalog = fakeCatalog({})

  respond(200, listed)
  local ok, r = Commands.run(catalog, { command = "profiles", args = {} })
  eq(ok, true, "list ok")
  eq(#r.profiles, 2, "every status, not only ready")

  respond(200, listed)
  respond(200, { profile_id = "p1", name = "Matte 2026" })
  ok, r = Commands.run(catalog, { command = "rename_profile", args = { profile = "Matte", name = "  Matte 2026 " } })
  eq(ok, true, "rename ok: " .. tostring(r.error))
  local patch = requestTo("/v1/profiles/p1", "PATCH")
  local body = Json.decode(patch.body)
  eq(body.schema_version, "profile-update-v1", "schema")
  eq(body.name, "Matte 2026", "trimmed name")
  eq(body.accepted_marker, nil, "only the name changes")

  respond(200, listed)
  ok, r = Commands.run(catalog, { command = "rename_profile", args = { profile = "p1", name = "  " } })
  eq(ok, false, "a blank name is refused before the Bridge")

  respond(200, listed)
  respond(204, "")
  ok, r = Commands.run(catalog, { command = "delete_profile", args = { profile = "p2" } })
  eq(ok, true, "delete ok: " .. tostring(r.error))
  eq(r.deleted, "p2", "deleted id")
  eq(requestTo("/v1/profiles/p2", "DELETE").body, "", "a delete has no body")

  respond(200, listed)
  respond(404, { error = "profile not found" })
  ok, r = Commands.run(catalog, { command = "delete_profile", args = { profile = "p1" } })
  eq(ok, false, "the Bridge's error reaches the caller")
  assert(r.error:find("profile not found"), r.error)

  respond(200, listed)
  ok, r = Commands.run(catalog, { command = "delete_profile", args = { profile = "nope" } })
  eq(ok, false, "unknown profile")
end)

test("plugin channel init runs in a Lightroom-like plugin environment", function()
  fake.files[CONFIG_PATH] = Json.encode({ port = 1, token = "t", automation = false })
  local task
  local prefs = {}
  sdk.LrPrefs = { prefsForPlugin = function() return prefs end }
  sdk.LrTasks.startAsyncTask = function(fn) task = fn end
  -- Like Lightroom: the plugin's own environment, no _G, unknown names are an error.
  -- (Reading _G aborted the real start without any message.)
  local env = { import = import, LOC = LOC, require = require, pcall = pcall, math = math,
                tostring = tostring, tonumber = tonumber, type = type, error = error }
  setmetatable(env, { __index = function(_, name) error("undefined global " .. tostring(name), 2) end })
  local chunk = assert(loadfile(PLUGIN .. "Automation.lua"))
  setfenv(chunk, env)
  local ok, err = pcall(chunk)
  eq(ok, true, "init: " .. tostring(err))
  eq(type(task), "function", "task started")
  eq(prefs.automationGeneration, 1, "generation in prefs")
  ok, err = pcall(chunk)
  eq(prefs.automationGeneration, 2, "reload takes the next generation")

  -- The channel runs without test mode too; a newer generation ends it. Here the Bridge is
  -- unreachable (port 1): it waits, and the "reload" during the wait ends the loop.
  local sleep, waits = sdk.LrTasks.sleep, {}
  unreachable()
  sdk.LrTasks.sleep = function(s) waits[#waits + 1] = s; prefs.automationGeneration = 99 end
  task()
  sdk.LrTasks.sleep = sleep
  eq(#waits, 1, "polled once, then ended")
  eq(waits[1], 5, "Bridge away: waits longer than the 2 s poll")
end)

test("menu scripts compile", function()
  for _, file in ipairs({ "Info.lua", "TrainProfile.lua", "ApplyProfile.lua", "BridgeStatus.lua", "CullPhotos.lua",
                          "Actions.lua", "Automation.lua", "AutomationCommands.lua", "Retouch.lua", "RetouchKinds.lua", "Fresh.lua", "Markers.lua", "ManageProfiles.lua" }) do
    assert(loadfile(PLUGIN .. file))
  end
  local info = assert(loadfile(PLUGIN .. "Info.lua"))()
  eq(info.LrToolkitIdentifier, "xyz.calotype.lightroom", "toolkit id")
  local v = info.VERSION
  local source = assert(io.open(PLUGIN .. "AutomationCommands.lua")):read("*a")
  eq(source:match('PLUGIN_VERSION = "([%d%.]+)"'), v.major .. "." .. v.minor .. "." .. v.revision,
     "the version the automation ping reports")
  for _, item in ipairs(info.LrLibraryMenuItems) do
    assert(io.open(PLUGIN .. item.file), "menu file exists: " .. item.file)
  end
end)

print(string.format("\n%d passed, %d failed", passed, failed))
os.exit(failed == 0 and 0 or 1)
