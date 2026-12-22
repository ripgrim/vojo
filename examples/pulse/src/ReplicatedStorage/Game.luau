--!strict
-- Pure transitions keep double clicks and late timers from advancing a new round.
export type State = {
    phase: "ready" | "watch" | "play" | "clear" | "lost" | "won",
    pattern: {number},
    step: number,
    light: number,
    best: number,
    taps: number,
}

export type Action = { kind: "start" | "tick" | "press" | "dim", pad: number?, token: number? }

local Game = {}
Game.maximum = 8
Game.initial = { phase = "ready", pattern = {}, step = 0, light = 0, best = 0, taps = 0 } :: State

function Game.reduce(state: State, action: Action): State
    local next = table.clone(state)
    local phase = state.phase
    if action.kind == "start" and (phase == "ready" or phase == "lost" or phase == "won") then
        next.pattern = {math.random(4), math.random(4), math.random(4)}
        next.phase, next.step, next.light = "watch", 1, 0
    elseif action.kind == "tick" and phase == "clear" then
        next.pattern = table.clone(state.pattern)
        table.insert(next.pattern, math.random(4))
        next.phase, next.step, next.light = "watch", 1, 0
    elseif action.kind == "tick" and phase == "watch" then
        if state.light ~= 0 then
            next.light = 0
            next.step += 1
            if next.step > #state.pattern then
                next.phase, next.step = "play", 1
            end
        else
            next.light = state.pattern[state.step]
        end
    elseif action.kind == "press" and phase == "play" then
        local pad = assert(action.pad)
        next.taps += 1
        next.light = pad
        if state.pattern[state.step] ~= pad then
            next.phase = "lost"
        elseif state.step == #state.pattern then
            next.best = math.max(state.best, state.step)
            next.phase = if state.step == Game.maximum then "won" else "clear"
        else
            next.step += 1
        end
    elseif action.kind == "dim" and action.token == state.taps and phase == "play" then
        next.light = 0
    else
        return state
    end
    return next
end

return Game
