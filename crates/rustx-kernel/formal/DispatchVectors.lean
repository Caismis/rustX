import Dispatch
open Dispatch

def main : IO Unit := do
  IO.println "["
  let bits := [false, true]
  for s in bits do
    for q in bits do
      for p in [Foreground.vacant, .runnable, .cancelled] do
        let mut row := ""
        for j in [Job.none, .ready, .claimed] do
          for c in choices.filter (eligible s q p j) do
            let label := match c with
              | .idle => "Idle"
              | .schedule => "Schedule"
              | .run => "Run"
              | .inbox => "Inbox"
              | .goal => "Goal"
              | .cleanup => "Cleanup"
            row := row ++ s!" Dispatch::{label},"
        IO.println row
  IO.println "]"
