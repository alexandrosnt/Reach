//go:build !wasip1

package reach

// hostCall lets a plugin's own tests compile and run without Reach.
func hostCall([]byte) []byte {
	return []byte(`{"error":"not running in Reach"}`)
}
