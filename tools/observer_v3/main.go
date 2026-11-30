// Reads frames from an Explorer endpoint with AnyShake Observer's own v3
// reader code and prints what Observer decodes. See run.sh.

package main

import (
	"context"
	"encoding/binary"
	"flag"
	"fmt"
	"os"
	"strings"
	"time"
)

func main() {
	addr := flag.String("addr", "127.0.0.1:30100", "explorer TCP endpoint")
	want := flag.Int("packets", 100, "frames to read (accepted plus rejected)")
	flag.Parse()

	t := &TcpTransportImpl{host: *addr, timeout: 5 * time.Second}
	if err := t.Open(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer t.Close()
	maxBytes, done := observerReadArgs()
	g := &ExplorerProtoImplV3{ChannelCodes: []string{"EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN", "CH7", "CH8"}}
	delim := []byte{0xEF, 0x10, 0x01, 0xFE}
	accepted, rejected := 0, 0
	for accepted+rejected < *want {
		recvBuf, timeout, _, err := t.ReadUntil(context.Background(), maxBytes, done, 2*time.Second)
		if err != nil {
			fmt.Fprintln(os.Stderr, "read:", err)
			os.Exit(1)
		}
		if timeout {
			fmt.Println("timeout")
			continue
		}
		// processPacket's checks, in Observer's order.
		if len(recvBuf) < 17+len(delim) || !strings.HasSuffix(string(recvBuf), string(delim)) {
			rejected++
			fmt.Println("reject framing")
			continue
		}
		p := recvBuf[:len(recvBuf)-len(delim)]
		if err := g.verifyChecksum(p); err != nil {
			rejected++
			fmt.Println("reject", err)
			continue
		}
		mcuTs := int64(binary.LittleEndian.Uint64(p[:8]))
		cfg := binary.LittleEndian.Uint32(p[8:12])
		chunk, size, chans := g.getChannelSize(cfg)
		if len(p) != 17+size {
			rejected++
			fmt.Println("reject length", len(p), 17+size)
			continue
		}
		g.updatePacketDelay(mcuTs, cfg, binary.LittleEndian.Uint32(p[12:16]))
		var vb [4]byte
		copy(vb[:], p[12:16])
		g.getVariableData(mcuTs, cfg, vb)
		g.getChannelData(chans, p[16:len(p)-1], chunk)
		accepted++
		slot := (mcuTs / 1000) % 10
		fmt.Printf("frame ts=%d cfg=%08x interval=%v rate=%d gnss=%v slot=%d ready=%v\n",
			mcuTs, cfg, g.parsePacketInterval(cfg), g.parseSampleRate(cfg), g.parseGnssAvailibility(cfg), slot, g.variablesReady())
		for _, ch := range chans {
			var sb strings.Builder
			fmt.Fprintf(&sb, "data %d %s %d %d", ch.ChannelId, ch.DataType, mcuTs, g.parseSampleRate(cfg))
			for _, v := range ch.Data {
				fmt.Fprintf(&sb, " %d", v)
			}
			fmt.Println(sb.String())
		}
		if slot == 5 {
			fmt.Printf("delay known=%v value=%v\n", g.stream.packetDelayKnown, g.stream.packetDelay)
		}
		if s := g.deviceStatus.gnss; slot == 6 && s != nil {
			fmt.Printf("gnss locked=%v fix=%v time=%v sats=%d hdop=%v\n", s.Locked, s.FixValid, s.TimeValid, s.Satellites, *s.HDOP)
		}
	}
	id, _ := g.deviceVariable.GetDeviceId()
	fmt.Printf("summary accepted=%d rejected=%d device=%08X variables_complete=%v\n", accepted, rejected, id, g.variablesReady())
}
