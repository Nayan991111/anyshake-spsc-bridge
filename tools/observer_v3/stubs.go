// Minimal stand-ins for the Observer types the extracted methods touch.
// Setters store, getters report "not set" as an error, as Observer's do.

package main

import (
	"errors"
	"sync"
	"time"
)

type ExplorerOptions struct{ Latitude, Longitude, Elevation float64 }

type ChannelData struct {
	ChannelCode string
	ChannelId   int
	ByteSize    int
	DataType    string
	Data        []int32
}

type GnssStatus struct {
	Locked, FixValid, TimeValid bool
	HDOP                        *float64
	Satellites                  int
	PPSAgeSeconds               *int
}

type explorerStreamV3 struct {
	packetDelay       time.Duration
	packetDelayKnown  bool
	packetDelayConfig uint32
}

type DeviceVariable struct {
	deviceId                                    *uint32
	latitude, longitude, elevation, temperature *float64
}

var errUnset = errors.New("not set")

func (v *DeviceVariable) SetDeviceId(x *uint32)     { v.deviceId = x }
func (v *DeviceVariable) SetLatitude(x *float64)    { v.latitude = x }
func (v *DeviceVariable) SetLongitude(x *float64)   { v.longitude = x }
func (v *DeviceVariable) SetElevation(x *float64)   { v.elevation = x }
func (v *DeviceVariable) SetTemperature(x *float64) { v.temperature = x }
func get[T any](p *T) (T, error) {
	var zero T
	if p == nil {
		return zero, errUnset
	}
	return *p, nil
}
func (v *DeviceVariable) GetDeviceId() (uint32, error)       { return get(v.deviceId) }
func (v *DeviceVariable) GetLatitude(bool) (float64, error)  { return get(v.latitude) }
func (v *DeviceVariable) GetLongitude(bool) (float64, error) { return get(v.longitude) }
func (v *DeviceVariable) GetElevation() (float64, error)     { return get(v.elevation) }
func (v *DeviceVariable) GetTemperature() (float64, error)   { return get(v.temperature) }

type DeviceStatus struct{ gnss *GnssStatus }

func (s *DeviceStatus) SetGnssStatus(x *GnssStatus) { s.gnss = x }

type ExplorerProtoImplV3 struct {
	ChannelCodes    []string
	ExplorerOptions ExplorerOptions
	stream          explorerStreamV3
	deviceVariable  DeviceVariable
	deviceStatus    DeviceStatus
	flagMutex       sync.Mutex
	variableAllSet  bool
}
