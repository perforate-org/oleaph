// An app routed by gin.
package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/perforate-org/oleaph-go"
)

func main() {
	gin.SetMode(gin.ReleaseMode)
	r := gin.New()
	r.GET("/users/:id", func(c *gin.Context) { c.String(http.StatusOK, "gin "+c.Param("id")) })
	oleaph.Serve(r)
}
