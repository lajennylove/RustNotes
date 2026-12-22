;; Cover image: when the note's `cover` property links to a file in the
;; vault (cover: "[[An Image.jpeg]]"), shows that image above the note, at
;; most 256 x 256 pixels. Written from the behaviour of the MIT-licensed
;; Obsidian plugin of the same name (github.com/mircomacrelli/cover-image);
;; none of its code is used.
(module
  (import "rustnotes" "note_property" (func $property (param i32 i32) (result i64)))
  (import "rustnotes" "resolve_link" (func $resolve (param i32 i32) (result i64)))
  (import "rustnotes" "show_header_image" (func $show (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "cover")
  ;; The host's strings go after the constants; every call is a fresh
  ;; instance, so a bump allocator is enough.
  (global $heap (mut i32) (i32.const 64))

  (func (export "rn_alloc") (param $len i32) (result i32)
    (local $ptr i32) (local $end i32) (local $have i32)
    (local.set $ptr (global.get $heap))
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    ;; Grow the memory (64 KiB pages) when the string does not fit.
    (local.set $have (i32.mul (memory.size) (i32.const 65536)))
    (if (i32.gt_u (local.get $end) (local.get $have))
      (then
        (if (i32.eq
              (memory.grow
                (i32.div_u
                  (i32.add (i32.sub (local.get $end) (local.get $have)) (i32.const 65535))
                  (i32.const 65536)))
              (i32.const -1))
          (then unreachable))))
    (global.set $heap (local.get $end))
    (local.get $ptr))

  (func (export "rn_note_header")
    (local $value i64) (local $path i64)
    (local.set $value (call $property (i32.const 0) (i32.const 5)))
    (if (i64.eq (local.get $value) (i64.const -1)) (then return))
    (local.set $path
      (call $resolve
        (i32.wrap_i64 (i64.shr_u (local.get $value) (i64.const 32)))
        (i32.wrap_i64 (local.get $value))))
    (if (i64.eq (local.get $path) (i64.const -1)) (then return))
    (call $show
      (i32.wrap_i64 (i64.shr_u (local.get $path) (i64.const 32)))
      (i32.wrap_i64 (local.get $path))
      (i32.const 256)
      (i32.const 256))))
