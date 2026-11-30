--[[ Register photos with the Bridge and wait for a job, with progress and cancel. ]]

local LrTasks = import "LrTasks"

local BridgeClient = require "BridgeClient"
local PhotoData = require "PhotoData"

local JobWait = {}

local STATUS_TEXT = {
  waiting_for_photos = LOC "$$$/Calotype/Job/Uploading=Preparing and uploading photos",
  queued = LOC "$$$/Calotype/Job/Queued=Waiting for the server",
  running = LOC "$$$/Calotype/Job/Running=Working on the server",
}

local POLL_SECONDS = 2
local MAX_BRIDGE_FAILURES = 30 -- about one minute without Bridge

--- Register photos. Returns { uuids, photosByUuid, formats, skipped } or nil, error.
--- Photos go to the Bridge this many at a time (one call each).
JobWait.BATCH = 100

function JobWait.registerPhotos(photos, progress)
  local result = { uuids = {}, photosByUuid = {}, formats = {}, skipped = {} }
  local bodies = {}
  for i, photo in ipairs(photos) do
    if progress:isCanceled() then return nil, "canceled" end
    if i % 25 == 1 then
      progress:setCaption(LOC("$$$/Calotype/Job/Reading=Reading photo ^1 of ^2", i, #photos))
      progress:setPortionComplete(i - 1, 2 * #photos)
    end
    local body, formatType = PhotoData.collect(photo)
    if not body then
      local reason = formatType -- collect() returns nil, reason for unusable photos
      result.skipped[#result.skipped + 1] = reason
    else
      bodies[#bodies + 1] = body
      result.uuids[#result.uuids + 1] = body.lr_catalog_uuid
      result.photosByUuid[body.lr_catalog_uuid] = photo
      result.formats[formatType] = true
    end
  end

  local batched = true
  for first = 1, #bodies, JobWait.BATCH do
    if progress:isCanceled() then return nil, "canceled" end
    local last = math.min(first + JobWait.BATCH - 1, #bodies)
    progress:setCaption(LOC("$$$/Calotype/Job/Handing=Handing photo ^1 of ^2 to the Bridge", last, #bodies))
    progress:setPortionComplete(#photos + last, 2 * #photos)
    local chunk = {}
    for i = first, last do chunk[#chunk + 1] = bodies[i] end
    local reply, err, status
    if batched then
      reply, err, status = BridgeClient.registerPhotos(chunk)
      -- An older Bridge without the batch route: one call per photo, as before.
      if err and (status == 404 or status == 405) then batched = false end
    end
    if not batched then
      err = nil
      for _, body in ipairs(chunk) do
        reply, err = BridgeClient.registerPhoto(body)
        if err then break end
      end
    end
    if err then return nil, err end
    if not reply then return nil, "no answer from the Bridge" end
  end
  progress:setPortionComplete(1, 1)
  return result
end

--- Poll until the job is completed or failed. Returns the job state, or nil, error.
-- If the user cancels, returns nil, "canceled" — the job keeps running in the Bridge.
function JobWait.waitForJob(jobId, progress, label)
  progress:setIndeterminate()
  local failures = 0
  while true do
    if progress:isCanceled() then return nil, "canceled" end
    local job, err = BridgeClient.job(jobId)
    if job then
      failures = 0
      if job.status == "completed" or job.status == "failed" then return job end
      progress:setCaption(LOC("$$$/Calotype/Job/Status=^1: ^2 ...", label, STATUS_TEXT[job.status] or job.status))
    else
      failures = failures + 1
      if failures >= MAX_BRIDGE_FAILURES then return nil, err end
      progress:setCaption(LOC("$$$/Calotype/Job/WaitingBridge=^1: waiting for the Bridge ...", label))
    end
    LrTasks.sleep(POLL_SECONDS)
  end
end

return JobWait
