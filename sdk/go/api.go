package reach

// Level is how serious a message is.
type Level string

const (
	Info    Level = "info"
	Warning Level = "warning"
	Error   Level = "error"
)

type args map[string]any

// Log writes to Reach's log. It takes no permission.
func Log(level Level, message string) {
	_ = call("log", args{"level": level, "message": message}, nil)
}

// Notify shows a message in Reach. Permission: notify.
func Notify(level Level, message string) error {
	return call("notify", args{"level": level, "message": message}, nil)
}

// Connection is an open SSH connection.
type Connection struct {
	ID       string `json:"id"`
	Host     string `json:"host"`
	Port     int    `json:"port"`
	Username string `json:"username"`
}

// Connections lists the open SSH connections. Permission:
// ssh_list_connections.
func Connections() ([]Connection, error) {
	var list []Connection
	err := call("ssh.connections", args{}, &list)
	return list, err
}

// Exec runs a command on a connection and returns what it printed. The
// server's shell reads command, so quote what you put in it. Permission:
// ssh_exec.
func Exec(connection, command string) (string, error) {
	var out string
	err := call("ssh.exec", args{"connection": connection, "command": command}, &out)
	return out, err
}

// File is an entry of a folder on a server.
type File struct {
	Name        string `json:"name"`
	Path        string `json:"path"`
	IsDirectory bool   `json:"isDirectory"`
	Size        uint64 `json:"size"`
}

// ListDir lists a folder on a server. Permission: sftp_list.
func ListDir(connection, path string) ([]File, error) {
	var list []File
	err := call("sftp.list", args{"connection": connection, "path": path}, &list)
	return list, err
}

// ReadFile reads a text file on a server. Permission: sftp_read.
func ReadFile(connection, path string) (string, error) {
	var text string
	err := call("sftp.read", args{"connection": connection, "path": path}, &text)
	return text, err
}

// WriteFile writes a text file on a server. Permission: sftp_write.
func WriteFile(connection, path, content string) error {
	return call("sftp.write", args{"connection": connection, "path": path, "content": content}, nil)
}

// Vault names a vault. What is in it stays with Reach.
type Vault struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

// Vaults lists the vaults. Permission: vault_read.
func Vaults() ([]Vault, error) {
	var list []Vault
	err := call("vault.list", args{}, &list)
	return list, err
}

// HTTPGet returns the body of an address. Permission: http.
func HTTPGet(url string) (string, error) {
	var body string
	err := call("http.get", args{"url": url}, &body)
	return body, err
}

// HTTPPost sends JSON to an address and returns the answer. Permission: http.
func HTTPPost(url, json string) (string, error) {
	var body string
	err := call("http.post", args{"url": url, "body": json}, &body)
	return body, err
}
