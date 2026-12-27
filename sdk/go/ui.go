package reach

// Page is what a plugin shows.
type Page struct {
	Title    string    `json:"title"`
	Elements []Element `json:"elements"`
}

// Element is one part of a page. Make it with the functions below.
type Element map[string]any

func Text(content string) Element {
	return Element{"type": "text", "content": content}
}

func Heading(content string) Element {
	return Element{"type": "heading", "content": content}
}

// Button runs the plugin's action of that name.
func Button(label, action string) Element {
	return Element{"type": "button", "label": label, "action": action}
}

// Input is a text field. Actions get its value in their params, under key.
func Input(label, key, value string) Element {
	return Element{"type": "input", "label": label, "key": key, "value": value}
}

func Table(headers []string, rows [][]string) Element {
	if headers == nil {
		headers = []string{}
	}
	if rows == nil {
		rows = [][]string{}
	}
	return Element{"type": "table", "headers": headers, "rows": rows}
}

func Code(content, language string) Element {
	return Element{"type": "code", "content": content, "language": language}
}

func Alert(level Level, content string) Element {
	return Element{"type": "alert", "level": level, "content": content}
}

func Divider() Element {
	return Element{"type": "divider"}
}
