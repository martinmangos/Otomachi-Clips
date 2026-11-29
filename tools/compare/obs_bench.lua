-- Lets the benchmark drive OBS through files in one folder, with no network
-- port and no keystrokes: "save" saves the replay buffer, "stop" stops it.
-- OBS writes "started" and "saved" (the clip's path) back (ADR-039).
obs = obslua
local folder = nil

local function write(name, text)
    local file = io.open(folder .. "/" .. name .. ".tmp", "w")
    if file then
        file:write(text)
        file:close()
        os.rename(folder .. "/" .. name .. ".tmp", folder .. "/" .. name)
    end
end

local function taken(name)
    local file = io.open(folder .. "/" .. name, "r")
    if not file then
        return false
    end
    file:close()
    os.remove(folder .. "/" .. name)
    return true
end

local function on_event(event)
    if event == obs.OBS_FRONTEND_EVENT_REPLAY_BUFFER_STARTED then
        write("started", "ok")
    elseif event == obs.OBS_FRONTEND_EVENT_REPLAY_BUFFER_SAVED then
        write("saved", obs.obs_frontend_get_last_replay())
    end
end

local function poll()
    if taken("save") then
        obs.obs_frontend_replay_buffer_save()
    end
    if taken("stop") then
        obs.obs_frontend_replay_buffer_stop()
    end
end

function script_description()
    return "OtomachiClips benchmark control"
end

function script_load(settings)
    folder = obs.obs_data_get_string(settings, "folder")
    obs.obs_frontend_add_event_callback(on_event)
    obs.timer_add(poll, 50)
    -- The replay buffer may already be running when the script loads.
    if obs.obs_frontend_replay_buffer_active() then
        write("started", "ok")
    end
end
