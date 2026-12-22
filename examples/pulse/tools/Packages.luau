--!strict
-- Editor surface for the bundled modules. Only used by the source map.
type Dispatch<A> = (A) -> ()
type React = {
    useReducer: <S, A>((S, A) -> S, S) -> (S, Dispatch<A>),
    useState: (<S>(() -> S) -> (S, Dispatch<S | ((S) -> S)>))
        & (<S>(S) -> (S, Dispatch<S | ((S) -> S)>)),
    useEffect: (() -> (() -> ())?, {any}?) -> (),
    createElement: <P>(string | ((P) -> any), P?, {any}?) -> any,
    Event: {[string]: any},
    Fragment: any,
    [string]: any,
}
type Root = { render: (Root, any) -> (), unmount: (Root) -> () }
type Renderer = { createRoot: (ScreenGui) -> Root, [string]: any }
return (nil :: any) :: { React: React, ReactRoblox: Renderer }
