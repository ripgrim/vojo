import(tree["StarterPlayerScripts/Main"])
flush()
local function click(button)
    find(button).Activated.fire()
    flush()
end
local function advance()
    assert(#queue>0, "Missing timer")
    table.remove(queue,1).fn()
    flush()
end
local function watch()
    local pattern = {}
    for _=1,40 do
        if find("Prompt").Text == "Your turn" then return pattern end
        advance()
        if find("Prompt").Text == "Watch the pattern" then
            for i=1,4 do
                if find("Pad"..i).BackgroundColor3[1] == 255 and find("Pad"..i).BackgroundColor3[2] == 255 then
                    table.insert(pattern,i)
                end
            end
        end
    end
    error("Stuck watching")
end
assert(find("Start").Text == "Start game")
click("Start")
click("Pad1") -- ignored during playback
local first = watch()
assert(#first == 3)
click("Pad"..(first[1]%4+1))
assert(string.find(find("Prompt").Text, "Missed"))
click("Start")
for length=3,8 do
    local pattern = watch()
    assert(#pattern == length, "Wrong sequence length")
    for _, index in pattern do click("Pad"..index) end
end
assert(find("Best").Text == "BEST 08")
assert(find("Start").Text == "Play again")
click("Start")
assert(#watch() == 3 and find("Best").Text == "BEST 08")
print("PASS: mounted ReactRoblox, replayed lights, lost, restarted, cleared all six rounds and kept best")
