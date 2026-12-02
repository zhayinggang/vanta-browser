package main

import (
	"context"
	"log"
	"time"
)

func startBookmarkRetention(parent context.Context, archive func(context.Context) error, firstRunAfter, interval time.Duration) func() {
	ctx, cancel := context.WithCancel(parent)
	done := make(chan struct{})
	go func() {
		defer close(done)
		timer := time.NewTimer(firstRunAfter)
		defer timer.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-timer.C:
				if err := archive(ctx); err != nil && ctx.Err() == nil {
					log.Print("Bookmark retention sweep failed")
				}
				timer.Reset(interval)
			}
		}
	}()
	return func() {
		cancel()
		<-done
	}
}
