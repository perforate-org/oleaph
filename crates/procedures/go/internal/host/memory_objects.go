package host

import (
	"bytes"
	"crypto/md5"
	"encoding/hex"
	"maps"
	"regexp"
	"slices"
	"strings"
)

// bucketed is the objects of a bucket, by their keys.
type bucketed map[string]stored

type stored struct {
	Object
	body []byte
}

// What a bucket and an object may have.
const (
	mostKey      = 1024
	mostBody     = 16 << 10
	mostMetadata = 2 << 10
	mostListed   = 1000
	voucherID    = 32
)

var bucketName = regexp.MustCompile(`^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$`)

// bucket is the objects of the bucket, for a call that does as access says.
func (m *Memory) bucket(name, key string, access Access) (bucketed, Fault) {
	objects, made := m.buckets[name]
	switch {
	case !bucketName.MatchString(name) || key == "" || len(key) > mostKey:
		return nil, Misnamed
	case !made:
		return nil, NoSuchBucket
	case access == Writes && m.onlyReads():
		return nil, OnlyReads
	}
	return objects, Done
}

// aKey stands for the key where an operation is of none.
const aKey = "-"

func (m *Memory) onlyReads() bool { return m.call != nil && m.call.access == Reads }

func (m *Memory) CreateBucket(name string) Fault {
	switch _, fault := m.bucket(name, aKey, Writes); fault {
	case NoSuchBucket:
	case Done:
		return BucketExists
	default:
		return fault
	}
	if m.onlyReads() {
		return OnlyReads
	}
	if m.buckets == nil {
		m.buckets = map[string]bucketed{}
	}
	m.buckets[name] = bucketed{}
	m.undone(func() { delete(m.buckets, name) })
	return Done
}

func (m *Memory) object(bucket, key string) (stored, Fault) {
	objects, fault := m.bucket(bucket, key, Reads)
	if fault != Done {
		return stored{}, fault
	}
	held, ok := objects[key]
	if !ok {
		return stored{}, NoSuchKey
	}
	return held, Done
}

func (m *Memory) HeadObject(bucket, key string) (Object, Fault) {
	held, fault := m.object(bucket, key)
	return held.Object, fault
}

func (m *Memory) ReadObject(bucket, key string) ([]byte, Fault) {
	held, fault := m.object(bucket, key)
	return bytes.Clone(held.body), fault
}

func (m *Memory) PutObject(bucket, key string, upload Upload, when When) (Object, Fault) {
	objects, fault := m.bucket(bucket, key, Writes)
	if fault != Done {
		return Object{}, fault
	}
	was, had := objects[key]
	metadata, size := map[string]string{}, 0
	for name, value := range upload.Metadata {
		metadata[strings.ToLower(name)] = value
		size += len(name) + len(value)
	}
	switch {
	case had && when == Absent:
		return Object{}, Exists
	case len(upload.Body) > mostBody:
		return Object{}, BodyTooLarge
	case size > mostMetadata:
		return Object{}, MetadataTooLarge
	}
	sum := md5.Sum(upload.Body)
	object := Object{uint64(len(upload.Body)), upload.ContentType, `"` + hex.EncodeToString(sum[:]) + `"`, metadata, m.Now()}
	objects[key] = stored{object, bytes.Clone(upload.Body)}
	m.undone(func() {
		if delete(objects, key); had {
			objects[key] = was
		}
	})
	return object, Done
}

func (m *Memory) DeleteObject(bucket, key string) Fault {
	objects, fault := m.bucket(bucket, key, Writes)
	if was, had := objects[key]; had {
		delete(objects, key)
		m.undone(func() { objects[key] = was })
	}
	return fault
}

func (m *Memory) ListObjects(bucket, prefix, after string, limit uint32) ([]NamedObject, Fault) {
	objects, fault := m.bucket(bucket, aKey, Reads)
	var listed []NamedObject
	for _, key := range slices.Sorted(maps.Keys(objects)) {
		if uint32(len(listed)) == min(limit, mostListed) {
			break
		}
		if strings.HasPrefix(key, prefix) && key > after {
			listed = append(listed, NamedObject{key, objects[key].Object})
		}
	}
	return listed, fault
}

func (m *Memory) Vouch(bucket string, id []byte, _ Voucher) Fault {
	if len(id) != voucherID {
		return Unvouchable
	}
	return m.Revoke(bucket, id)
}

func (m *Memory) Revoke(bucket string, _ []byte) Fault {
	_, fault := m.bucket(bucket, aKey, Writes)
	return fault
}

func (m *Memory) OpenObject(bucket, key string, _ uint64) Fault {
	_, fault := m.bucket(bucket, key, Writes)
	return fault
}

func (m *Memory) CloseObject(bucket, key string) Fault { return m.OpenObject(bucket, key, 0) }
