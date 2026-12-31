// An app routed by echo.
package main

import (
	"net/http"

	"github.com/labstack/echo/v4"
	"github.com/perforate-org/oleaph-go"
)

func main() {
	e := echo.New()
	e.GET("/users/:id", func(c echo.Context) error { return c.String(http.StatusOK, "echo "+c.Param("id")) })
	oleaph.Serve(e)
}
