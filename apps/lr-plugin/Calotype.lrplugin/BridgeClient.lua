--[[ HTTP client for the local Bridge (packages/contracts/openapi/plugin-bridge-api.yaml).

Port and token come from bridge.json, which the Bridge writes on first start.
Every function returns `result, errorMessage`. Call only from an async task.
]]

local LrFileUtils = import "LrFileUtils"
local LrHttp = import "LrHttp"
local LrPathUtils = import "LrPathUtils"

local Json = require "Json"
local Log = require "Log"

local BridgeClient = {}

--- Returned instead of a body for "204 No Content" (e.g. no automation command waiting).
BridgeClient.NO_CONTENT = setmetatable({}, { __tostring = function() return "no content" end })

local CONFIG_DIR = "Calotype"
local CONFIG_FILE = "bridge.json"
local NOT_RUNNING = LOC "$$$/Calotype/Bridge/NotRunning=The Calotype Bridge is not running. Start the Bridge app and try again."

-- Lightroom's Lua sandbox has no os.getenv (and may lack `os` entirely): never call it blindly.
local function env(name)
  local ok, value = pcall(function() return os and os.getenv and os.getenv(name) end)
  if ok then return value end
  return nil
end

local function standardPath(name)
  local ok, value = pcall(LrPathUtils.getStandardFilePath, name)
  if ok then return value end
  return nil
end

local function configCandidates()
  local list = {}
  local function add(base, ...)
    if not base or base == "" then return end
    local path = base
    for _, part in ipairs({ ... }) do path = LrPathUtils.child(path, part) end
    list[#list + 1] = path
  end
  -- Windows: %APPDATA%\Calotype, macOS: ~/Library/Application Support/Calotype
  add(env("CALOTYPE_BRIDGE_DATA_DIR"), CONFIG_FILE)
  add(standardPath("appData"), CONFIG_DIR, CONFIG_FILE)
  add(env("APPDATA"), CONFIG_DIR, CONFIG_FILE)
  local home = standardPath("home")
  add(home, "AppData", "Roaming", CONFIG_DIR, CONFIG_FILE)                  -- Windows
  add(home, "Library", "Application Support", CONFIG_DIR, CONFIG_FILE)      -- macOS
  -- Before the rename (ADR 006) until a newer Bridge has moved the folder.
  for _, old in ipairs({ "Tarsier", "LRFrameFlow" }) do
    add(standardPath("appData"), old, CONFIG_FILE)
    add(env("APPDATA"), old, CONFIG_FILE)
  end
  return list
end

function BridgeClient.loadConfig()
  for _, path in ipairs(configCandidates()) do
    if LrFileUtils.exists(path) == "file" then
      local ok, cfg = pcall(Json.decode, LrFileUtils.readFile(path))
      if ok and type(cfg) == "table" and cfg.port and cfg.token then
        return cfg, nil, path
      end
      return nil, LOC("$$$/Calotype/Bridge/ConfigDamaged=The Bridge settings file is damaged: ^1", path)
    end
  end
  return nil, LOC "$$$/Calotype/Bridge/NoConfig=No Bridge settings found. Start the Calotype Bridge app once, then try again."
end

local function request(method, path, body)
  local cfg, err = BridgeClient.loadConfig()
  if not cfg then return nil, err end

  local url = string.format("http://127.0.0.1:%d%s", cfg.port, path)
  local headers = {
    { field = "X-Calotype-Token", value = cfg.token },
    { field = "Content-Type", value = "application/json" },
  }
  local raw, response
  if method == "GET" then
    raw, response = LrHttp.get(url, headers, 15)
  else
    -- LrHttp.post sends any method (PATCH, DELETE); a DELETE has no body.
    raw, response = LrHttp.post(url, body ~= nil and Json.encode(body) or "", headers, method, 30)
  end

  local status = response and response.status
  if not raw or not status then
    Log.warn("bridge unreachable: %s %s", method, path)
    return nil, NOT_RUNNING
  end

  if status == 204 then return BridgeClient.NO_CONTENT end
  local ok, data = pcall(Json.decode, raw)
  if status >= 200 and status < 300 then
    if not ok then return nil, LOC "$$$/Calotype/Bridge/Unreadable=The Bridge sent an unreadable answer." end
    return data
  end
  local message = ok and type(data) == "table" and data.error or raw
  Log.warn("bridge %s %s -> %s: %s", method, path, tostring(status), tostring(message))
  if status == 401 then
    return nil, LOC "$$$/Calotype/Bridge/TokenMismatch=The Bridge rejected the plugin (token mismatch). Restart Lightroom and the Bridge."
  end
  return nil, LOC("$$$/Calotype/Bridge/Error=Bridge error ^1: ^2", tostring(status), tostring(message)), status
end

function BridgeClient.health()
  return request("GET", "/health")
end

function BridgeClient.registerPhoto(body)
  return request("POST", "/v1/photos", body)
end

--- Many photos in one call (bridge-photo-batch-v1). Returns data, or nil, error, HTTP status
--- (404 from a Bridge older than the batch route).
function BridgeClient.registerPhotos(bodies)
  return request("POST", "/v1/photos/batch", { schema_version = "bridge-photo-batch-v1", photos = bodies })
end

function BridgeClient.photo(uuid)
  return request("GET", "/v1/photos/" .. uuid)
end

function BridgeClient.queueTrain(body)
  return request("POST", "/v1/jobs/train", body)
end

function BridgeClient.queueEdit(body)
  return request("POST", "/v1/jobs/edit", body)
end

function BridgeClient.queueCull(body)
  return request("POST", "/v1/jobs/cull", body)
end

function BridgeClient.job(jobId)
  return request("GET", "/v1/jobs/" .. jobId)
end

function BridgeClient.profiles()
  return request("GET", "/v1/profiles")
end

--- Rename a profile and/or change its marker (only the fields given change).
function BridgeClient.updateProfile(profileId, fields)
  local body = { schema_version = "profile-update-v1" }
  for k, v in pairs(fields) do body[k] = v end
  return request("PATCH", "/v1/profiles/" .. profileId, body)
end

--- Delete a profile (the server only hides it). Returns BridgeClient.NO_CONTENT on success.
function BridgeClient.deleteProfile(profileId)
  return request("DELETE", "/v1/profiles/" .. profileId)
end

--- The next command for Lightroom (from the window or a test), or BridgeClient.NO_CONTENT.
function BridgeClient.pluginNext()
  return request("GET", "/v1/plugin/next")
end

--- How far a running command is ({ done, total, caption }), for the window.
function BridgeClient.pluginProgress(id, progress)
  return request("POST", "/v1/plugin/commands/" .. tostring(id) .. "/progress", progress)
end

function BridgeClient.pluginResult(id, ok, result)
  return request("POST", "/v1/plugin/commands/" .. tostring(id) .. "/result", { ok = ok, result = result })
end

return BridgeClient
