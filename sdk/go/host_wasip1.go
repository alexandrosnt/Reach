package reach

import (
	"runtime"
	"unsafe"
)

//go:wasmimport reach read
func hostRead(ptr unsafe.Pointer, size uint32)

//go:wasmimport reach call
func hostRequest(ptr unsafe.Pointer, size uint32) uint32

//go:wasmimport reach reply
func hostReply(ptr unsafe.Pointer, size uint32)

//go:wasmexport reach_handle_v1
func handleV1(size uint32) {
	out := handle(read(size))
	hostReply(unsafe.Pointer(unsafe.SliceData(out)), uint32(len(out)))
	runtime.KeepAlive(out)
}

func hostCall(request []byte) []byte {
	size := hostRequest(unsafe.Pointer(unsafe.SliceData(request)), uint32(len(request)))
	runtime.KeepAlive(request)
	return read(size)
}

func read(size uint32) []byte {
	buf := make([]byte, size)
	hostRead(unsafe.Pointer(unsafe.SliceData(buf)), size)
	return buf
}
