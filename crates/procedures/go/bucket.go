package oleaph

import (
	"iter"
	"time"

	"github.com/perforate-org/oleaph-go/internal/host"
)

// Bucket is files of the space, in Oleaph Storage. The space grants the app its objects with
// "write:objects/", or "read:objects/" if it only reads them.
//
// A call puts and reads files of at most 16 KiB. For larger ones it gives a page a [Voucher], with which
// the page reads or puts them itself.
type Bucket struct{ name string }

// NewBucket names a bucket, which [Bucket.Create] makes.
func NewBucket(name string) Bucket { return Bucket{name} }

// Object is what is known of a file.
type Object struct {
	Size        int64
	ContentType string
	// ETag is quoted, as HTTP has it.
	ETag string
	// Metadata is what it was put with, by names in lowercase.
	Metadata map[string]string
	Created  time.Time
}

func objectOf(o host.Object) Object {
	return Object{int64(o.Size), o.ContentType, o.ETag, o.Metadata, time.UnixMilli(int64(o.Created)).UTC()}
}

// Upload is what [Bucket.Put] puts.
type Upload struct {
	// Body is at most 16 KiB.
	Body []byte
	// ContentType is application/octet-stream if it is empty.
	ContentType string
	// Metadata is at most 2 KiB, names and all.
	Metadata map[string]string
}

// Create makes the bucket, the app's own, which no other app reaches, and no client of S3. It says
// whether there was none: call it in a [Setup], or before each first use.
func (b Bucket) Create() bool {
	fault := host.DB.CreateBucket(b.name)
	if fault == host.BucketExists {
		return false
	}
	fault.Refuse()
	return true
}

// Head is what is known of the file at key, and whether there is one.
func (b Bucket) Head(key string) (Object, bool) {
	told, fault := host.DB.HeadObject(b.name, key)
	return objectOf(told), there(fault)
}

// Get is the content of the file at key, and whether there is one.
func (b Bucket) Get(key string) ([]byte, bool) {
	body, fault := host.DB.ReadObject(b.name, key)
	return body, there(fault)
}

// there is whether there is an object, unless it was refused to tell.
func there(fault host.Fault) bool {
	if fault == host.NoSuchKey {
		return false
	}
	fault.Refuse()
	return true
}

// Put puts a file at key, in place of any that is there.
func (b Bucket) Put(key string, upload Upload) Object {
	put, fault := b.put(key, upload, host.Always)
	fault.Refuse()
	return put
}

// PutNew puts a file at key, unless one is there: it says whether it did.
func (b Bucket) PutNew(key string, upload Upload) (Object, bool) {
	put, fault := b.put(key, upload, host.Absent)
	if fault == host.Exists {
		return Object{}, false
	}
	fault.Refuse()
	return put, true
}

func (b Bucket) put(key string, upload Upload, when host.When) (Object, host.Fault) {
	if upload.ContentType == "" {
		upload.ContentType = "application/octet-stream"
	}
	put, fault := host.DB.PutObject(b.name, key, host.Upload(upload), when)
	return objectOf(put), fault
}

// Delete removes the file at key, if there is one.
func (b Bucket) Delete(key string) { host.DB.DeleteObject(b.name, key).Refuse() }

// All is every file, by its key, in the order of the keys.
func (b Bucket) All() iter.Seq2[string, Object] { return b.Under("") }

// Under is the files whose keys begin with prefix, in the order of the keys.
func (b Bucket) Under(prefix string) iter.Seq2[string, Object] {
	return func(yield func(string, Object) bool) {
		for after, size := "", uint32(firstPage); ; size = min(2*size, mostPage) {
			page, fault := host.DB.ListObjects(b.name, prefix, after, size)
			fault.Refuse()
			for _, o := range page {
				if !yield(o.Key, objectOf(o.Object)) {
					return
				}
				after = o.Key
			}
			if uint32(len(page)) < size {
				return
			}
		}
	}
}

// Voucher lets whoever holds it read or put files of any size at /_objects/<bucket>/<key>, without
// asking the app. The page makes its id and its secret, with newVoucher of the package @oleaph/signer,
// and tells the app the id alone.
type Voucher struct {
	// Prefix is what the keys that it reaches begin with: a whole key, to reach one file.
	Prefix string
	Access VoucherAccess
	// Until is when it ends.
	Until time.Time
	// Holder is who has to sign the request too: whoever knows the secret, if it is empty.
	Holder Principal
}

// VoucherAccess is what a voucher lets its holder do.
type VoucherAccess = host.VoucherAccess

const (
	// ToRead lets it read the files.
	ToRead = host.ToRead
	// ToWrite lets it put them, and read them.
	ToWrite = host.ToWrite
)

// Vouch records the voucher by its id, of 32 bytes, in place of any by it.
func (b Bucket) Vouch(id []byte, v Voucher) {
	if v.Holder != "" && v.Holder.Bytes() == nil {
		host.Refuse("the holder of a voucher is no principal")
	}
	host.DB.Vouch(b.name, id, host.Voucher{
		Prefix: v.Prefix, Access: v.Access, Until: millisAt(v.Until), Holder: v.Holder,
	}).Refuse()
}

// Revoke ends the voucher id, if there is one.
func (b Bucket) Revoke(id []byte) { host.DB.Revoke(b.name, id).Refuse() }

// Open lets anyone read the file at key until then. A key that is open before it has a file opens the
// file as it comes.
func (b Bucket) Open(key string, until time.Time) {
	host.DB.OpenObject(b.name, key, millisAt(until)).Refuse()
}

// Close ends what [Bucket.Open] began.
func (b Bucket) Close(key string) { host.DB.CloseObject(b.name, key).Refuse() }
