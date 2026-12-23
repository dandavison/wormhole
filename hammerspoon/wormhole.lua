-- Wormhole Hammerspoon module

local M = {}
local ring = require("ring")

M.host = "http://localhost:7117"
M.dashboardApp = nil -- nil => system default browser
M.guiAppPath = "/Applications/Wormhole.app"
M.selectRepeatDelay = 0.3     -- seconds held before cycling starts
M.selectRepeatInterval = 0.08 -- seconds between cycles when holding key
M.selectDebounce = 0.02       -- minimum seconds between down arrows

local selectTimer = nil
local selectTap = nil
local selectActive = false
local selectReverse = false
local lastMoveTime = 0

local function sendMove()
    local now = hs.timer.secondsSinceEpoch()
    if now - lastMoveTime < M.selectDebounce then return end
    lastMoveTime = now
    local key = selectReverse and "up" or "down"
    local down = hs.eventtap.event.newKeyEvent({}, key, true)
    local up = hs.eventtap.event.newKeyEvent({}, key, false)
    down:post()
    up:post()
end

local function stopSelect()
    selectActive = false
    local t = selectTimer
    selectTimer = nil
    if t then t:stop() end
end

local function startSelect(reverse)
    if selectActive then
        selectReverse = reverse
        return
    end
    selectActive = true
    selectReverse = reverse
    -- As with cmd+tab: the press that opens the GUI leaves its first entry (the
    -- previous project) selected; each further press moves one entry.
    local frontApp = hs.application.frontmostApplication()
    if frontApp and frontApp:name() == "Wormhole" then
        sendMove()
    else
        hs.application.launchOrFocus(M.guiAppPath)
    end
    selectTimer = hs.timer.doAfter(M.selectRepeatDelay, function()
        if not selectActive then return end
        selectTimer = hs.timer.doEvery(M.selectRepeatInterval, function()
            if not selectTimer or not selectActive then return end
            local frontApp = hs.application.frontmostApplication()
            if frontApp and frontApp:name() == "Wormhole" then
                sendMove()
            else
                stopSelect()
            end
        end)
    end)
end

function M.bindSelect(mods, key)
    local keyCode = hs.keycodes.map[key]
    local wantCmd = false
    for _, m in ipairs(mods) do
        if m == "cmd" then wantCmd = true end
    end

    selectTap = hs.eventtap.new({ hs.eventtap.event.types.keyDown, hs.eventtap.event.types.keyUp }, function(event)
        if event:getKeyCode() ~= keyCode then return false end

        if event:getType() == hs.eventtap.event.types.keyDown then
            local flags = event:getFlags()
            if wantCmd and not flags.cmd then return false end
            startSelect(flags.shift)
            return true
        else
            if selectActive then
                stopSelect()
                return true
            end
            return false
        end
    end)
    selectTap:start()
end

function M.select()
    local frontApp = hs.application.frontmostApplication()
    if frontApp and frontApp:name() == "Wormhole" then
        hs.eventtap.keyStroke({}, "down")
    else
        hs.application.launchOrFocus(M.guiAppPath)
    end
end

M.previous = ring.previous
M.next = ring.next
M.editor = ring.editor
M.terminal = ring.terminal

function M.pin()
    hs.http.asyncPost(M.host .. "/project/pin", "", nil, function() end)
end

function M.toggleTerminal()
    ring.hide()
    hs.http.asyncPost(M.host .. "/terminal/toggle", "", nil, function(status, body)
        if status ~= 200 then
            hs.alert.show("wormhole toggle failed", 0.5)
            return
        end
        local ok, data = pcall(hs.json.decode, body)
        local app = (ok and data and data.app) or "Terminal"
        local appPath = "/Applications/" .. app .. ".app"
        local img = hs.image.iconForFile(appPath)
        if img then
            img = img:size({ w = 64, h = 64 })
            hs.alert.showWithImage(
                app,
                img,
                { fadeInDuration = 0.05, fadeOutDuration = 0.1 },
                hs.screen.mainScreen(),
                0.5
            )
        else
            hs.alert.show(app, { fadeInDuration = 0.05, fadeOutDuration = 0.1 }, hs.screen.mainScreen(), 0.5)
        end
    end)
end

function M.openProject(name)
    hs.http.asyncGet(M.host .. "/project/switch/" .. name, nil, function() end)
end

function M.getOpenProjects()
    local projects = {}
    local handle = io.popen("wormhole project list")
    if handle then
        for line in handle:lines() do
            local project = line:match("^(%S+)")
            if project and project ~= "" then
                projects[project] = true
            end
        end
        handle:close()
    end
    return projects
end

-- Hotkey overlay showing project keybindings
-- keymap: table of {index -> project_name}
function M.createHotkeyOverlay(keymap)
    local alertId = nil

    return function()
        local openProjects = M.getOpenProjects()

        local lines = {}
        for i = 1, 9 do
            local repo = keymap[i]
            if repo then
                local isOpen = openProjects[repo]
                local line = string.format("%d    %s", i, repo)
                table.insert(lines, { text = line, available = isOpen })
            end
        end
        if keymap[0] then
            local isOpen = openProjects[keymap[0]]
            local line = string.format("0    %s", keymap[0])
            table.insert(lines, { text = line, available = isOpen })
        end

        if alertId then
            hs.alert.closeSpecific(alertId)
            alertId = nil
        else
            local styledText = hs.styledtext.new("")

            for i, lineData in ipairs(lines) do
                local color = lineData.available and { white = 1, alpha = 1 } or { white = 0.5, alpha = 0.7 }
                local text = lineData.text .. (i < #lines and "\n" or "")
                local styledLine = hs.styledtext.new(text, {
                    font = { size = 14 },
                    color = color
                })
                styledText = styledText .. styledLine
            end

            alertId = hs.alert.show(styledText, {
                fillColor = { white = 0.1, alpha = 0.9 },
                strokeColor = { white = 0.3, alpha = 1 },
                strokeWidth = 2,
                radius = 10,
                fadeInDuration = 0.15,
                fadeOutDuration = 0.15,
                atScreenEdge = 0
            }, "♾️")
        end
    end
end

-- Bind cmd+0-9 to open projects based on keymap
-- keymap: table of {index -> project_name}
function M.bindProjectHotkeys(keymap)
    for i = 0, 9 do
        hs.hotkey.bind({ "cmd" }, tostring(i), function()
            local repo = keymap[i]
            if repo then
                M.openProject(repo)
            end
        end)
    end
end

local dashboardPreviousApp = nil

local function defaultBrowserName()
    local bundleID = hs.urlevent.getDefaultHandler("http")
    return bundleID and hs.application.nameForBundleID(bundleID) or nil
end

function M.focusDashboard()
    local appName = M.dashboardApp or defaultBrowserName()
    local dashboardUrl = M.host .. "/"
    if not appName then
        hs.urlevent.openURL(dashboardUrl)
        return
    end

    local frontApp = hs.application.frontmostApplication()
    local isBrowser = frontApp and frontApp:name() == appName

    if isBrowser and dashboardPreviousApp then
        dashboardPreviousApp:activate()
        dashboardPreviousApp = nil
        return
    end

    if not isBrowser then
        dashboardPreviousApp = frontApp
    end

    local script = string.format([[
        (() => {
            const browser = Application("%s");
            browser.activate();
            const windows = browser.windows();
            for (const win of windows) {
                const tabs = win.tabs();
                for (let i = 0; i < tabs.length; i++) {
                    if (tabs[i].url().includes("localhost:7118")) {
                        win.activeTabIndex = i + 1;
                        return true;
                    }
                }
            }
            browser.openLocation("%s");
            return false;
        })()
    ]], appName, dashboardUrl)
    hs.osascript.javascript(script)
end

local rightOptionTap = nil

-- Run action when right option is pressed and released with no other key in
-- between, so that it still works as a modifier.
function M.onRightOptionTap(action)
    local wasRightAlt = false
    local otherKeyPressed = false

    rightOptionTap = hs.eventtap.new({
        hs.eventtap.event.types.flagsChanged,
        hs.eventtap.event.types.keyDown
    }, function(event)
        local eventType = event:getType()

        if eventType == hs.eventtap.event.types.keyDown then
            if wasRightAlt then
                otherKeyPressed = true
            end
            return false
        end

        local flags = event:getFlags()
        local rawFlags = event:getRawEventData().CGEventData.flags

        -- Right Alt: bit 0x40 in rawFlags indicates right-side modifier
        local isRightAlt = flags.alt and (rawFlags & 0x40) ~= 0

        if isRightAlt and not wasRightAlt then
            wasRightAlt = true
            otherKeyPressed = false
        elseif wasRightAlt and not flags.alt then
            if not otherKeyPressed then
                action()
            end
            wasRightAlt = false
            otherKeyPressed = false
        end

        return false
    end)
    rightOptionTap:start()
end

-- opts.dashboard = false leaves right option for the caller to bind with
-- onRightOptionTap; otherwise tapping it focuses the dashboard.
function M.bindKeys(keymap, opts)
    M.bindSelect({ "cmd" }, "f13")
    hs.hotkey.bind({ "cmd", "control" }, "left", M.previous)
    hs.hotkey.bind({ "cmd", "control" }, "right", M.next)
    hs.hotkey.bind({ "cmd", "control" }, "up", M.editor)
    hs.hotkey.bind({ "cmd", "control" }, "down", M.terminal)
    hs.hotkey.bind({ "cmd", "control" }, ".", M.pin)
    hs.hotkey.bind({ "cmd", "control" }, "w", M.toggleTerminal)
    hs.hotkey.bind({ "cmd", "alt" }, "k", M.createHotkeyOverlay(keymap))
    M.bindProjectHotkeys(keymap)
    ring.bind()
    if not (opts and opts.dashboard == false) then
        M.onRightOptionTap(M.focusDashboard)
    end
end

return M
