// Package httpx keeps transport errors and JSON decoding consistent across services.
package httpx

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/gin-gonic/gin/binding"

	"vanta-browser/server/internal/auth"
)

type Fault struct {
	Status        int    `json:"-"`
	Code          string `json:"code"`
	Message       string `json:"message"`
	LatestVersion *int64 `json:"latest_version,omitempty"`
}

func (f *Fault) Error() string { return f.Code }

var (
	Invalid      = &Fault{Status: 400, Code: "invalid_argument", Message: "Invalid request"}
	Unauthorized = &Fault{Status: 401, Code: "unauthorized", Message: "Authentication required"}
	NotReady     = &Fault{Status: 501, Code: "not_implemented", Message: "Service adapter is not connected"}
)

func Fail(c *gin.Context, err error) {
	var fault *Fault
	if !errors.As(err, &fault) {
		fault = &Fault{Status: 500, Code: "internal", Message: "Internal error"}
	}
	c.AbortWithStatusJSON(fault.Status, fault)
}
func Principal(c *gin.Context) auth.Principal { return c.MustGet("principal").(auth.Principal) }
func User(c *gin.Context) string              { return Principal(c).UserID }
func Available(ok bool) gin.HandlerFunc {
	return func(c *gin.Context) {
		if !ok {
			Fail(c, NotReady)
			return
		}
		c.Next()
	}
}
func reply[O any](c *gin.Context, status int, out O, err error) {
	if err != nil {
		Fail(c, err)
		return
	}
	if status == 204 || status == 202 {
		c.Status(status)
		return
	}
	c.JSON(status, out)
}
func Read[O any](status int, f func(*gin.Context) (O, error)) gin.HandlerFunc {
	return func(c *gin.Context) {
		out, err := f(c)
		reply(c, status, out, err)
	}
}
func JSON[I, O any](status int, f func(*gin.Context, I) (O, error)) gin.HandlerFunc {
	return func(c *gin.Context) {
		var in I
		c.Request.Body = http.MaxBytesReader(c.Writer, c.Request.Body, 2<<20)
		decoder := json.NewDecoder(c.Request.Body)
		decoder.DisallowUnknownFields()
		if err := decoder.Decode(&in); err != nil {
			Fail(c, Invalid)
			return
		}
		if err := decoder.Decode(&struct{}{}); err != io.EOF {
			Fail(c, Invalid)
			return
		}
		if err := binding.Validator.ValidateStruct(&in); err != nil {
			Fail(c, Invalid)
			return
		}
		out, err := f(c, in)
		reply(c, status, out, err)
	}
}
