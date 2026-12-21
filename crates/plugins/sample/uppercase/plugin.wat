;; A RustNotes plugin in WebAssembly text: one command that upper-cases
;; the selection's ASCII letters. See docs/PLUGINS.md for the ABI.
(module
  (import "rustnotes" "register_command" (func $register (param i32 i32 i32 i32)))
  (import "rustnotes" "selection" (func $selection (result i64)))
  (import "rustnotes" "replace_selection" (func $replace (param i32 i32)))
  (import "rustnotes" "set_status" (func $status (param i32 i32)))
  (memory (export "memory") 1)
  ;; A bump allocator: memory is fresh for every call.
  (global $heap (mut i32) (i32.const 1024))
  (data (i32.const 0) "upper")
  (data (i32.const 16) "Uppercase selection")
  (data (i32.const 64) "Nothing selected")
  (func (export "rn_alloc") (param $n i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $n)))
    (local.get $p))
  (func (export "rn_init")
    (call $register (i32.const 0) (i32.const 5) (i32.const 16) (i32.const 19)))
  (func (export "rn_run") (param $cmd i32) (param $cmd_len i32)
    (local $r i64) (local $p i32) (local $n i32) (local $i i32) (local $c i32)
    (local.set $r (call $selection))
    (if (i64.lt_s (local.get $r) (i64.const 0))
      (then
        (call $status (i32.const 64) (i32.const 16))
        (return)))
    (local.set $p (i32.wrap_i64 (i64.shr_u (local.get $r) (i64.const 32))))
    (local.set $n (i32.wrap_i64 (local.get $r)))
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (local.set $c (i32.load8_u (i32.add (local.get $p) (local.get $i))))
        (if (i32.and (i32.ge_u (local.get $c) (i32.const 97))
                     (i32.le_u (local.get $c) (i32.const 122)))
          (then
            (i32.store8 (i32.add (local.get $p) (local.get $i))
                        (i32.sub (local.get $c) (i32.const 32)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (call $replace (local.get $p) (local.get $n))))
