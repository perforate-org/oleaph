(component
  (core module $main
    ;; types
    (type $number (func (param i32) (result i32)))
    (import "host" "tick" (func $tick (result i32)))
    (import "host" "tock" (func $host_tock (result i32)))
    (table 32 funcref)
    (memory (export "memory") 1)
    (global $first (mut i32) (i32.const 7))
    (global $second (mut i64) (i64.const 11))
    (global $third (mut f32) (f32.const 1.5))
    (global $fourth (mut f64) (f64.const 2.5))
    (elem (i32.const 16) func $tock $out $deep $twice $thrice $tick $tock)
    (data (i32.const 64) "\05")

    ;; Shared by apps.
    (func $tock (result i32)
      call $host_tock
      global.get $first
      i32.add)
    (func $out (param i32) (result i32)
      local.get 0
      call $twice
      local.get 0
      call $twice
      i32.add
      (call_indirect (result i32) (i32.add (i32.const (; slot ;) 16) (i32.const 5)))
      i32.add
      i32.const 1
      return_call $thrice)
    (func $deep (param i32) (result i32)
      (block (result i32)
        (if (result i32) (i32.gt_u (local.get 0) (i32.const 100))
          (then (call $deep (i32.sub (local.get 0) (i32.const 1))))
          (else
            (call_indirect (type $number)
              (local.get 0)
              (i32.add (i32.const (; slot ;) 16) (i32.const 3))))))
      (global.set $first (i32.add (global.get $first) (i32.const 1)))
      (i32.wrap_i64 (global.get $second))
      i32.add
      (i32.trunc_f64_s (f64.add (f64.promote_f32 (global.get $third)) (global.get $fourth)))
      i32.add)

    ;; The app's own.
    (func $twice (param i32) (result i32)
      local.get 0
      i32.const 2
      i32.mul
      (i32.load8_u offset=64 (i32.const 0))
      i32.add)
    (func $thrice (param i32 i32) (result i32)
      local.get 0
      i32.const 3
      i32.mul
      local.get 1
      i32.add)
    (func $ask (result i32)
      return_call $tock)
    ;; functions
    (func $run (export "run") (param i32) (result i32)
      local.get 0
      call $out
      local.get 0
      call $deep
      i32.add
      call $ask
      i32.add
      call $tick
      i32.add
      (call_indirect (result i32) (i32.const (; slot ;) 16))
      i32.add
      i32.const 1234
      i32.add)
    (export "shared" (func $out))
    (export "asked" (func $tick))
    (export "table" (table 0))
    (export "first" (global $first))
  )
  (core module $host_module
    (global $count (mut i32) (i32.const 1000))
    (global (export "one") (mut i32) (i32.const 1))
    (func (export "unused") (param i64))
    (func (export "tick") (result i32)
      (global.set $count (i32.add (global.get $count) (i32.const 1)))
      global.get $count)
    (func (export "tock") (result i32)
      (global.set $count (i32.mul (global.get $count) (i32.const 3)))
      global.get $count))
  (core module $after
    (import "main" "run" (func $run (param i32) (result i32)))
    (import "main" "shared" (func $shared (param i32) (result i32)))
    (import "main" "asked" (func $asked (result i32)))
    (import "main" "first" (global $first (mut i32)))
    (import "main" "memory" (memory 0))
    (import "host" "tick" (func $tick (result i32)))
    (func (export "run") (param i32) (result i32)
      (i32.add (call $run (local.get 0)) (call $shared (local.get 0)))
      (i32.add (call $asked) (call $tick))
      i32.add
      (i32.add (global.get $first) (i32.load8_u (i32.const 64)))
      i32.add))
  (core instance $host (instantiate $host_module))
  (; again ;)
  (core instance $app (instantiate $main (with "host" (instance $host))))
  (core instance $last (instantiate $after
    (with "main" (instance $app))
    (with "host" (instance $host))))
  (func (export "run") (param "given" u32) (result u32)
    (canon lift (core func $last "run")))
)
