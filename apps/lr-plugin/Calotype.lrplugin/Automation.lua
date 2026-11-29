--[[ LrInitPlugin: the plugin channel — Lightroom's side of the Calotype window.

While Lightroom runs, the plugin asks the Bridge every two seconds for a command from the window
(GET /v1/plugin/next), runs it with AutomationCommands and posts the result back. The window's
commands (`AutomationCommands.PLUGIN`: folders, select, apply, train …) are always allowed; the
end-to-end test commands only when bridge.json says "automation": true (the Bridge checks too).
Without a running Bridge it waits longer between tries and logs only once.

Lightroom specifics this file is built around (each one found in a real run):
- Reading an undefined global raises an error: this file uses no globals at all.
- On "Reload Plug-in" the new plugin starts before the old one is unloaded: every start
  takes a new generation number (kept in the plugin prefs) and a loop runs only while its
  number is current, so an old loop ends by itself.
- Catalog and HTTP calls yield; plain pcall cannot yield, LrTasks.pcall can. ]]

local LrApplication = import "LrApplication"
local LrDialogs = import "LrDialogs"
local LrPrefs = import "LrPrefs"
local LrTasks = import "LrTasks"

-- Loaded here, not inside the task: the only start that ever worked in Lightroom did so.
local AutomationCommands = require "AutomationCommands"
local AutomationState = require "AutomationState"
local BridgeClient = require "BridgeClient"
local Log = require "Log"

-- The generation lives in the plugin's prefs, not in a global: Lightroom raises an
-- error when an undefined global is read.
local prefs = LrPrefs.prefsForPlugin()
local generation = (tonumber(prefs.automationGeneration) or 0) + 1
prefs.automationGeneration = generation
Log.info("plugin init (channel generation %d)", generation)

local function current()
  return prefs.automationGeneration == generation
end

local IDLE_SECONDS = 2
local AWAY_SECONDS = { 5, 10, 30 } -- Bridge not reachable: wait longer each time

LrTasks.startAsyncTask(function()
  local started, startErr = LrTasks.pcall(function()
    local failures = 0

    local function step()
      local cfg = BridgeClient.loadConfig()
      local tests = cfg ~= nil and cfg.automation == true
      AutomationState.enabled = tests
      local command, err = BridgeClient.pluginNext()
      if not current() then return end -- a newer plugin took over while we were waiting
      if command == BridgeClient.NO_CONTENT then
        if failures > 0 then Log.info("plugin channel: Bridge reachable again") end
        failures = 0
        LrTasks.sleep(IDLE_SECONDS)
      elseif command then
        failures = 0
        Log.info("plugin channel: %s #%s", tostring(command.command), tostring(command.id))
        local ok, result = AutomationCommands.run(LrApplication.activeCatalog(), command, { tests = tests })
        local _, postErr = BridgeClient.pluginResult(command.id, ok, result)
        if postErr then
          -- Never leave the sender waiting: report the failure in a small result instead.
          Log.warn("plugin channel: result not delivered: %s", postErr)
          BridgeClient.pluginResult(command.id, false, { error = "result not delivered: " .. tostring(postErr) })
        end
      else
        if failures == 0 then Log.warn("plugin channel: %s", tostring(err)) end
        failures = failures + 1
        LrTasks.sleep(AWAY_SECONDS[math.min(failures, #AWAY_SECONDS)])
      end
    end

    while current() do
      -- One failing step must never end the channel.
      local ok, err = LrTasks.pcall(step)
      if not ok then
        Log.warn("plugin channel step failed: %s", tostring(err))
        LrTasks.sleep(5)
      end
    end
    Log.info("plugin channel of generation %d ended", generation)
  end)
  if not started then
    LrDialogs.message("Calotype", "Plugin channel failed to start: " .. tostring(startErr), "critical")
  end
end)
