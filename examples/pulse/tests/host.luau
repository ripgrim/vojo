-- Small in-memory host. The actual React renderer, scheduler, signals and UI
-- logic run from the built VRTX. The engine-specific layout is checked in Studio.
local bit32, debug, newproxy, utf8 = nil, nil, nil, nil
local function typeof(value)
    if type(value) == "table" and value.ClassName then return "Instance" end
    return type(value)
end
local function signal()
    local event = {}
    function event:Connect(fn)
        self.fire = fn
        return {Disconnect = function() self.fire = nil end}
    end
    return event
end
local Instance = {}
local objects = {}
function Instance.new(class)
    local obj = {ClassName = class, Name = class}
    table.insert(objects, obj)
    if class == "TextButton" then
        obj.Activated, obj.MouseEnter, obj.MouseLeave = signal(), signal(), signal()
    end
    function obj:Destroy()
        for _, child in self:GetChildren() do child:Destroy() end
        self.Parent, self.destroyed = nil, true
    end
    function obj:GetChildren()
        local list = {}
        for _, child in objects do
            if child.Parent == self then table.insert(list, child) end
        end
        return list
    end
    function obj:GetDescendants()
        local list = self:GetChildren()
        local i = 1
        while i <= #list do
            for _, child in list[i]:GetChildren() do table.insert(list, child) end
            i += 1
        end
        return list
    end
    function obj:WaitForChild(name) return assert(self[name],name) end
    return obj
end
local function find(name)
    for _, obj in objects do
        if obj.Name == name and obj.Parent then return obj end
    end
    error("Missing " .. name)
end
local function create(...) return {...} end
local Color3 = {fromRGB = create}
local UDim, UDim2, Vector2 = {new=create}, {new=create, fromScale=create, fromOffset=create}, {new=create}
local Enum = {Font={Oswald=1,Mono=2},TextXAlignment={Left=1,Right=2}}
local workspace = {CurrentCamera = {ViewportSize = {X=1024,Y=768}}}
local game = {RunService={Heartbeat=signal()}, Players={LocalPlayer=Instance.new("Player")}}
game.Players.LocalPlayer.PlayerGui = Instance.new("PlayerGui")
function game:GetService(name) return assert(self[name], name) end
local queue = {}
local task = {}
function task.delay(delay, fn)
    table.insert(queue,{delay=delay, fn=fn})
end
local function flush()
    for _=1,200 do
        local index = nil
        for i, job in queue do
            if job.delay == 0 then index = i break end
        end
        if not index then return end
        table.remove(queue,index).fn()
    end
    error("Scheduler did not settle")
end
local tree = {[""]=game}
local sources, cache = {}, {}
local function add(path, parent, class, name, body)
    local obj = Instance.new(class)
    tree[path], obj.Name, obj.Parent, sources[obj] = obj, name, tree[parent], body
    tree[parent][name] = obj
end
local function import(obj)
    if not cache[obj] then cache[obj] = assert(sources[obj], "Missing module")(obj, import) end
    return cache[obj]
end
